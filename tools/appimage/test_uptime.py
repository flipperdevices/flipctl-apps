"""Checks for the Uptime script's CPU busy gauge, run without /proc or a device.

The script is loaded in Node with stubbed fs, os and flipctl modules. Synthetic
/proc/stat snapshots are fed in for each draw so the gauge can be checked against the
three cases from the issue: load left over after work stops, high I/O wait, and a short
CPU spike before the load average catches up.
"""

import json
import shutil
import subprocess
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent.parent
UPTIME = REPO / "apps" / "System" / "uptime.fap.js"


def run_scenario(snapshots):
    """Load a fresh copy of the script and draw it once per snapshot."""
    script = r"""
const fs = require("node:fs");
const source = fs.readFileSync(process.argv[1], "utf8").replace(/^#!.*\n/, "");
const snapshots = JSON.parse(fs.readFileSync(0, "utf8"));
let current = snapshots[0];
const flipctl = {
    pair: (label, value, dim = false) => ({ kind: 0, label, value, dim }),
    rule: () => ({ kind: 1 }),
    gauge: (label, value, percent) => ({ kind: 2, label, value, percent }),
    detail: (options) => ({ run() { globalThis.__detail = options; } }),
};
const fakeFs = {
    readFileSync(path) {
        if (path === "/proc/uptime") return current.uptime;
        if (path === "/proc/loadavg") return current.loadavg;
        if (path === "/proc/stat") return current.stat;
        throw new Error(`unexpected read: ${path}`);
    },
};
const fakeOs = { cpus: () => Array.from({ length: 8 }, () => ({})) };
const fakeRequire = (name) => {
    if (name === "node:fs") return fakeFs;
    if (name === "node:os") return fakeOs;
    if (name === "flipctl") return flipctl;
    return require(name);
};
const module = { exports: {} };
fakeRequire.main = module;
new Function("require", "module", "exports", source)(fakeRequire, module, module.exports);
const rows = module.exports.rows;
const out = snapshots.map((snapshot) => {
    current = snapshot;
    const drawn = rows();
    const gauge = drawn.find((row) => row.kind === 2);
    return { label: gauge.label, value: gauge.value, percent: gauge.percent };
});
process.stdout.write(JSON.stringify(out));
"""
    if shutil.which("node") is None:
        raise unittest.SkipTest("node not installed")
    result = subprocess.run(
        ["node", "-e", script, str(UPTIME)],
        input=json.dumps(snapshots),
        text=True,
        capture_output=True,
        check=True,
    )
    return json.loads(result.stdout)


UPTIME_ROW = "12345.67 98765.43\n"


def stat(user, nice, system, idle, iowait, irq=0, softirq=0, steal=0):
    return (
        f"cpu  {user} {nice} {system} {idle} {iowait} {irq} {softirq} {steal}\n"
        "cpu0 0 0 0 0 0 0 0 0\n"
    )


class BusyGauge(unittest.TestCase):
    def draw(self, snapshots):
        return run_scenario(snapshots)

    def test_first_draw_shows_no_value(self):
        result = self.draw(
            [{"uptime": UPTIME_ROW, "loadavg": "8.00 8.00 8.00 1/100 123\n", "stat": stat(0, 0, 0, 1000, 0)}]
        )
        self.assertEqual(result[0]["label"], "Busy of 8")
        self.assertEqual(result[0]["value"], "")
        self.assertEqual(result[0]["percent"], 0)

    def test_workload_stopped_with_load_still_high(self):
        # 8 cores over one second: 800 jiffies all idle, load average still at 8.
        result = self.draw(
            [
                {"uptime": UPTIME_ROW, "loadavg": "8.00 8.00 8.00 1/100 123\n", "stat": stat(0, 0, 0, 1000, 0)},
                {"uptime": UPTIME_ROW, "loadavg": "8.00 8.00 8.00 1/100 123\n", "stat": stat(0, 0, 0, 1800, 0)},
            ]
        )
        self.assertEqual(result[1], {"label": "Busy of 8", "value": "0%", "percent": 0})

    def test_high_io_wait(self):
        # 760 of 800 jiffies idle or in iowait, 40 busy: 5%.
        result = self.draw(
            [
                {"uptime": UPTIME_ROW, "loadavg": "8.00 8.00 8.00 1/100 123\n", "stat": stat(0, 0, 0, 1000, 0)},
                {
                    "uptime": UPTIME_ROW,
                    "loadavg": "8.00 8.00 8.00 1/100 123\n",
                    "stat": stat(40, 0, 0, 1080, 680),
                },
            ]
        )
        self.assertEqual(result[1], {"label": "Busy of 8", "value": "5%", "percent": 5})

    def test_short_cpu_spike_before_load_rises(self):
        # 800 busy jiffies against a low load average: 100%.
        result = self.draw(
            [
                {"uptime": UPTIME_ROW, "loadavg": "0.40 0.40 0.40 1/100 123\n", "stat": stat(0, 0, 0, 1000, 0)},
                {
                    "uptime": UPTIME_ROW,
                    "loadavg": "0.40 0.40 0.40 1/100 123\n",
                    "stat": stat(1800, 0, 0, 1000, 0),
                },
            ]
        )
        self.assertEqual(result[1], {"label": "Busy of 8", "value": "100%", "percent": 100})


if __name__ == "__main__":
    unittest.main()
