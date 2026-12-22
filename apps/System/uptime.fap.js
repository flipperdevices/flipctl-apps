#!/usr/bin/env node
// /// flipctl
// name = "Uptime"
// icon = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAA4AAAAOCAYAAAAfSC3RAAAATUlEQVR42q2S2woAIAxCNfr/X7aXgojJaHUeJ7vgJA4kCQEkGdWhCQyhHjW4IaveUCWb7LTyxn5zze6sbbT2T+rmZEb8f0c1OXzO6i0Dqp9L12hJUxYAAAAASUVORK5CYII="
// status = true
// ///
//
// How long this machine has been up, and how hard it is working.
//
// One file is the whole app. The block above is its manifest, which flipctl reads
// without running this, and the runtime it asks for is the one its extension names:
// `js`, which the JavaScript runtime bundle answers to. What draws is the panel's own
// widget library through the `flipctl` module that runtime carries, so no token and
// no geometry is repeated here.
//
// Everything on screen comes from three files in procfs and nothing else, read once a
// second: /proc/uptime for how long and how much of it was idle, /proc/loadavg for
// the load and the process counts, and /proc/stat for the CPU time counters the busy
// gauge differences between two readings.

"use strict";

const fs = require("node:fs");
const os = require("node:os");
const flipctl = require("flipctl");

const CORES = os.cpus().length;

// Days, hours, minutes, seconds, dropping the units that are zero from the left.
// Seconds are shown only while there are no days, since a machine up for a week does
// not need them and the row has a right edge.
function spell(seconds) {
    const day = Math.floor(seconds / 86400);
    const hour = Math.floor((seconds % 86400) / 3600);
    const minute = Math.floor((seconds % 3600) / 60);
    const second = Math.floor(seconds % 60);
    if (day > 0) {
        return `${day}d ${hour}h ${minute}m`;
    }
    if (hour > 0) {
        return `${hour}h ${minute}m ${second}s`;
    }
    return minute > 0 ? `${minute}m ${second}s` : `${second}s`;
}

function reading(path) {
    try {
        return fs.readFileSync(path, "utf8").trim();
    } catch {
        return "";
    }
}

// Two numbers: seconds since boot, and seconds all the cores have spent idle. The
// second one is a sum across cores, so the share of a machine that has been idle is
// it divided by the uptime and the core count.
function uptime() {
    const [up, idle] = reading("/proc/uptime").split(/\s+/).map(Number);
    return { up: up || 0, idle: idle || 0 };
}

// The three load averages, then how many processes are runnable out of how many there
// are, then the last pid, which nothing here needs.
function loadavg() {
    const fields = reading("/proc/loadavg").split(/\s+/);
    const [running, total] = (fields[3] || "0/0").split("/");
    return {
        one: Number(fields[0]) || 0,
        five: Number(fields[1]) || 0,
        fifteen: Number(fields[2]) || 0,
        running: running || "0",
        total: total || "0",
    };
}

// The aggregate CPU line from /proc/stat: user, nice, system, idle, iowait, irq,
// softirq, steal. Guest time is already counted in user and nice, so it is left out.
// Returns the idle total (idle plus iowait) and the total across all fields, or null
// when the line is missing or unreadable.
function cpuTimes(stat) {
    const line = stat.split("\n").find((row) => row.startsWith("cpu "));
    if (!line) {
        return null;
    }
    const fields = line.trim().split(/\s+/).slice(1, 9).map(Number);
    if (fields.length < 4 || fields.some((value) => !Number.isFinite(value))) {
        return null;
    }
    const idle = fields[3] + (fields[4] || 0);
    const total = fields.reduce((sum, value) => sum + value, 0);
    return { idle, total };
}

// Share of CPU time that was not idle between two readings of /proc/stat, 0 to 100.
// Null until there are two readings to difference.
function busyPercent(previous, current) {
    if (!previous || !current) {
        return null;
    }
    const total = current.total - previous.total;
    const idle = current.idle - previous.idle;
    if (total <= 0) {
        return null;
    }
    const busy = Math.round((1 - idle / total) * 100);
    return Math.max(0, Math.min(100, busy));
}

let lastCpu = null;

function rows() {
    const { up, idle } = uptime();
    const load = loadavg();
    // Real CPU utilization from the change in /proc/stat since the previous draw.
    // Load average counts tasks in uninterruptible sleep and trails behind short
    // spikes, so it is not a utilization figure.
    const cpu = cpuTimes(reading("/proc/stat"));
    const busy = busyPercent(lastCpu, cpu);
    if (cpu) {
        lastCpu = cpu;
    }
    const wasIdle = up > 0 ? Math.round((idle / (up * CORES)) * 100) : 0;
    const booted = new Date(Date.now() - up * 1000);
    const clock = booted.toTimeString().slice(0, 5);
    const day = booted.toDateString().slice(4, 10);

    return [
        flipctl.pair("Uptime", spell(up)),
        flipctl.pair("Booted", `${day} ${clock}`),
        flipctl.rule(),
        flipctl.pair("Load", load.one.toFixed(2)),
        flipctl.pair("5m / 15m", `${load.five.toFixed(2)} ${load.fifteen.toFixed(2)}`, true),
        flipctl.pair("Processes", `${load.running} of ${load.total}`, true),
        flipctl.pair("Idle", `${wasIdle}%`, true),
        flipctl.gauge(`Busy of ${CORES}`, busy === null ? "" : `${busy}%`, busy === null ? 0 : busy),
    ];
}

function main() {
    // The gauge is sized around its own label, which is an app's to choose.
    flipctl.detail({ rows, buttons: ["Close", "", "", "", ""], fitGauges: true }).run({ every: 1 });
}

if (require.main === module) {
    main();
}

module.exports = { cpuTimes, busyPercent, rows };
