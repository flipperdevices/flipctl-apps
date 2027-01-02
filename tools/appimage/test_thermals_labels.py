"""Check the Thermals rows against temporary sysfs trees, without a panel."""

import importlib.util
import sys
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

SCRIPT = Path(__file__).resolve().parents[2] / "apps/System/thermals.fap.py"


class ThermalsLabels(unittest.TestCase):
    def setUp(self):
        spec = importlib.util.spec_from_file_location("thermals", SCRIPT)
        self.app = importlib.util.module_from_spec(spec)
        with patch.dict(sys.modules, flipctl=SimpleNamespace(pair=lambda name, value: (name, value))):
            spec.loader.exec_module(self.app)
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name)
        self.app.THERMAL = root / "thermal"
        self.app.ZONES_DT = root / "zones"
        self.app.HWMON = root / "hwmon"

    def chip(self, number, name, *channels):
        chip = self.app.HWMON / f"hwmon{number}"
        chip.mkdir(parents=True)
        (chip / "name").write_text(name)
        for i, (label, value) in enumerate(channels, 1):
            (chip / f"temp{i}_input").write_text(str(value))
            (chip / f"temp{i}_label").write_text(label)
        return chip

    def test_numbers_follow_devices_across_refreshes(self):
        second = self.chip(11, "nvme", ("Composite", 45000))
        first = self.chip(3, "nvme", ("Composite", 35000))
        self.assertEqual(self.app.rows(), [("#3 nvme", "35.0C"), ("#11 nvme", "45.0C")])
        (first / "temp1_input").write_text("45000")
        (second / "temp1_input").write_text("35000")
        self.assertEqual(self.app.rows(), [("#3 nvme", "45.0C"), ("#11 nvme", "35.0C")])
        (second / "temp1_input").write_text("unavailable")
        self.assertEqual(self.app.rows(), [("nvme", "45.0C")])

    def test_only_matching_channel_labels_get_numbers(self):
        self.chip(3, "nvme", ("Composite", 35000), ("Sensor 1", 0), ("Board", 25000))
        self.chip(11, "nvme", ("Composite", 35000), ("Sensor 1", 41000))
        self.assertEqual(self.app.rows(), [
            ("#3 nvme Composite", "35.0C"),
            ("#3 nvme Sensor 1", "0.0C"),
            ("nvme Board", "25.0C"),
            ("#11 nvme Composite", "35.0C"),
            ("#11 nvme Sensor 1", "41.0C"),
        ])

    def test_different_names_can_share_a_short_label(self):
        self.chip(2, "mt7921_phy0", ("", 30000))
        self.chip(4, "mt7921_phy1", ("", 32000))
        self.assertEqual(self.app.rows(), [("#2 Wi-Fi", "30.0C"), ("#4 Wi-Fi", "32.0C")])
