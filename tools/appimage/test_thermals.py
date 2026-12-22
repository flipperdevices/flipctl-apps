"""Checks for the Thermals script, run by ci/test.sh without sysfs or a device.

The script reads /sys/class/thermal and /sys/class/hwmon. Its fixtures here are
temporary directories laid out the same way, so each case runs without hardware.
"""

import importlib.util
import shutil
import sys
import tempfile
import types
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent.parent
SCRIPT = REPO / "apps/System/thermals.fap.py"


def load_thermals():
    # The script imports flipctl, which only the runtime on the device carries.
    if "flipctl" not in sys.modules:
        sys.modules["flipctl"] = types.ModuleType("flipctl")
    spec = importlib.util.spec_from_file_location("thermals", SCRIPT)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class Thermals(unittest.TestCase):
    def setUp(self):
        self.thermals = load_thermals()
        self.tmp = Path(tempfile.mkdtemp(prefix="flipctl-thermals-test-"))
        self.thermals.THERMAL = self.tmp / "thermal"
        self.thermals.HWMON = self.tmp / "hwmon"
        self.thermals.THERMAL.mkdir()
        self.thermals.HWMON.mkdir()

    def tearDown(self):
        shutil.rmtree(self.tmp)

    def add_zone(self, index, type_name, temp):
        zone = self.thermals.THERMAL / f"thermal_zone{index}"
        zone.mkdir()
        (zone / "type").write_text(type_name + "\n")
        if temp is not None:
            (zone / "temp").write_text(f"{temp}\n")
        return zone

    def add_chip(self, index, name, inputs, labels=None):
        chip = self.thermals.HWMON / f"hwmon{index}"
        chip.mkdir()
        (chip / "name").write_text(name + "\n")
        labels = labels or {}
        for channel, value in inputs.items():
            (chip / f"{channel}_input").write_text(f"{value}\n")
            if channel in labels:
                (chip / f"{channel}_label").write_text(labels[channel] + "\n")
        return chip

    def add_combo(self, zone_temp):
        zone = self.add_zone(0, "combo-sensor", zone_temp)
        self.add_chip(
            0,
            "combo_sensor",
            {"temp1": 25000, "temp2": 41000, "temp3": 0},
            {"temp1": "pack", "temp2": "board", "temp3": "cold"},
        )
        return zone

    def test_matching_name_hides_only_the_mirrored_channel(self):
        self.add_combo(25000)
        self.assertEqual(
            self.thermals.sensors(),
            [
                ("combo-sensor", 25000),
                ("combo_sensor board", 41000),
                ("combo_sensor cold", 0),
            ],
        )

    def test_invalid_zone_temperature_shows_every_channel(self):
        self.add_combo("not-a-number")
        self.assertEqual(
            self.thermals.sensors(),
            [
                ("combo_sensor pack", 25000),
                ("combo_sensor board", 41000),
                ("combo_sensor cold", 0),
            ],
        )

    def test_valid_zone_again_hides_only_the_mirrored_channel(self):
        zone = self.add_combo("not-a-number")
        self.assertEqual(len(self.thermals.sensors()), 3)
        (zone / "temp").write_text("25000\n")
        self.assertEqual(
            self.thermals.sensors(),
            [
                ("combo-sensor", 25000),
                ("combo_sensor board", 41000),
                ("combo_sensor cold", 0),
            ],
        )

    def test_unrelated_zone_leaves_the_chip_whole(self):
        self.add_zone(0, "other-sensor", 25000)
        self.add_chip(
            0,
            "combo_sensor",
            {"temp1": 25000, "temp2": 41000, "temp3": 0},
            {"temp1": "pack", "temp2": "board", "temp3": "cold"},
        )
        self.assertEqual(
            self.thermals.sensors(),
            [
                ("other-sensor", 25000),
                ("combo_sensor pack", 25000),
                ("combo_sensor board", 41000),
                ("combo_sensor cold", 0),
            ],
        )

    def test_mirrored_picks_the_matching_reading(self):
        self.assertEqual(self.thermals.mirrored([25000, 41000, 0], 25000), 0)
        self.assertEqual(self.thermals.mirrored([25000, 41000, 0], 0), 2)
        self.assertIsNone(self.thermals.mirrored([25000, 41000, 0], 30000))
        self.assertIsNone(self.thermals.mirrored([25000, 41000, 0], None))


if __name__ == "__main__":
    unittest.main()
