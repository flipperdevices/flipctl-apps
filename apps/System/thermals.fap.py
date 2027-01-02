#!/usr/bin/env python3
# /// flipctl
# name = "Thermals"
# version = "1.0.2"
# icon = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAA4AAAAOCAYAAAAfSC3RAAAAUElEQVR42r2RSQ7AMAgDGZT/f9m99GBFoVnUdo4gg8ERBbqJHVxQiXNnmA9pq0KA5Y295e83/nOjJAGMIvFazkRVL+Mt3JbTW2WW39ODjrgATw9nznKLd0AAAAAASUVORK5CYII="
# status = true
# ///
"""Every temperature sensor the kernel exposes, refreshed once a second.

The SoC carries one sensor per block rather than a single chip-wide figure, and
they do not agree: the one near the centre of the die reads several degrees below
either core cluster, so a tool reading one zone and a tool reading another
disagree about "the CPU temperature". This shows all of them at once, which is the
only way to see which one a given reading came from.

Thermal zones are the kernel's own list. hwmon is read as well and anything it
carries that has no zone is added, which is how the Wi-Fi chip's sensor appears:
it is a hwmon device and nothing registers it as a zone. A hwmon sensor that a
zone already reads is left out, so each sensor is one row.

The names are shortened to what the panel's left column holds. There are more
sensors than rows on one screen, so the list scrolls.
"""

import os
import pathlib
import re

import flipctl

THERMAL = pathlib.Path("/sys/class/thermal")
ZONES_DT = pathlib.Path("/sys/firmware/devicetree/base/thermal-zones")
HWMON = pathlib.Path("/sys/class/hwmon")

# What to call each sensor. The kernel's own names are too long for the column and
# say the same thing twice: every zone ends in -thermal. The clusters keep ARM's own
# big.LITTLE terms, which describe the cores rather than the use they are put to.
NAMES = {
    "package-thermal": "SoC",
    "bigcore-thermal": "Big cores",
    "littlecore-thermal": "Little cores",
    "gpu-thermal": "GPU",
    "npu-thermal": "NPU",
    "ddr-thermal": "DDR",
    "battery-thermal": "Battery",
}

# Chips whose names carry a revision or an instance number, matched with those
# flattened to underscores. The fuel gauge is any bq28z, and the Wi-Fi chip's phy
# number moves every time it is taken and given back.
PATTERNS = [
    (re.compile(r"bq28z\w*"), "Gauge"),
    (re.compile(r"mt79\w*_phy\d+"), "Wi-Fi"),
]


def read(path: pathlib.Path) -> str:
    try:
        return path.read_text().strip()
    except OSError:
        return ""


def milli(path: pathlib.Path) -> int | None:
    text = read(path)
    try:
        return int(text)
    except ValueError:
        return None


def celsius(value: int) -> str:
    """Tenths, which is what the sensors actually resolve to."""
    return f"{value / 1000:.1f}C"


def label(name: str) -> str:
    """Anything not named above keeps its own name without the shared suffix."""
    if name in NAMES:
        return NAMES[name]
    flat = name.replace("-", "_")
    for pattern, said in PATTERNS:
        if pattern.fullmatch(flat):
            return said
    return name.removesuffix("-thermal")


def hwmon_label(chip: pathlib.Path, name: str, extra: str) -> str:
    """A hwmon chip's name, or what the board wires it to when that is plainer."""
    device = pathlib.Path(os.path.realpath(chip / "device"))
    driver = pathlib.Path(os.path.realpath(device / "driver")).name
    # The charger's die temperature, which reaches hwmon through iio_hwmon.
    if name == "iio_hwmon" and extra == "tdie":
        return "Charger"
    if driver == "ntc-thermistor" and "battery" in device.name:
        return "Battery"
    return label(name)


def index(path: pathlib.Path, prefix: str) -> int:
    """Sort key, so zones stay in the kernel's order rather than readdir's."""
    try:
        return int(path.name[len(prefix) :])
    except ValueError:
        return 0


def zones() -> list[tuple[str, int]]:
    out = []
    if not THERMAL.is_dir():
        return out
    for zone in sorted(THERMAL.glob("thermal_zone*"), key=lambda p: index(p, "thermal_zone")):
        name = read(zone / "type")
        value = milli(zone / "temp")
        if name and value is not None:
            out.append((name, value))
    return out


def phandle(path: pathlib.Path) -> bytes:
    try:
        return path.read_bytes()[:4]
    except OSError:
        return b""


def zone_sensors(names: list[str]) -> set[bytes]:
    """The device-tree nodes the zones present read, as phandles.

    A sensor can register its zone through hwmon and keep a hwmon device of its own
    with a different name, the battery thermistor among them. Nothing in sysfs ties
    the two together; the zone's node naming its sensor does. Only the first sensor
    of a zone is taken, which is the only one these boards give a zone.
    """
    return {p for p in (phandle(ZONES_DT / name / "thermal-sensors") for name in names) if p}


def hwmon_only(known: set[str], covered: set[bytes]) -> list[tuple[str, int]]:
    """hwmon sensors that no thermal zone already covers.

    A zone's type spells itself with hyphens and its hwmon device with
    underscores, so the chip is matched with that flattened. The whole chip is
    skipped rather than each reading: the fuel gauge registers a zone and a hwmon
    whose only label is "temp", and matching on the label would show the pack
    twice under a name that says nothing.
    """
    if not HWMON.is_dir():
        return []
    readings = []
    devices: dict[str, set[int]] = {}
    for chip in sorted(HWMON.glob("hwmon*"), key=lambda p: index(p, "hwmon")):
        chip_name = read(chip / "name")
        if not chip_name or chip_name.replace("_", "-") in known:
            continue
        if phandle(chip / "device/of_node/phandle") in covered:
            continue
        number = index(chip, "hwmon")
        inputs = sorted(chip.glob("temp*_input"))
        for path in inputs:
            value = milli(path)
            if value is None:
                continue
            extra = read(pathlib.Path(str(path)[: -len("_input")] + "_label"))
            name = hwmon_label(chip, chip_name, extra)
            # One sensor is just the chip. Several have to be told apart, and a
            # label only helps when it says more than "temp".
            if len(inputs) > 1:
                name = f"{name} {extra or path.name.split('_')[0]}"
            devices.setdefault(name, set()).add(number)
            readings.append((number, name, value))
    # Use the hwmon number only where different chips share a visible label.
    return [
        (f"#{number} {name}" if len(devices[name]) > 1 else name, value)
        for number, name, value in readings
    ]


def sensors() -> list[tuple[str, int]]:
    found = zones()
    known = {name.replace("_", "-") for name, _ in found}
    covered = zone_sensors([name for name, _ in found])
    return [(label(name), value) for name, value in found] + hwmon_only(known, covered)


def rows() -> list[dict]:
    return [flipctl.pair(name, celsius(value)) for name, value in sensors()]


def main() -> None:
    # A sensor can appear when a driver loads, so the rows are read again each second
    # rather than once.
    flipctl.Detail(rows=rows, buttons=["Close", "", "", "", ""]).run(every=1)


if __name__ == "__main__":
    main()
