"""Video Player's playlist between AppRun and browser.lua.

A path can contain a line feed, so the app writes and reads NUL-terminated paths
instead of lines. These tests run the real AppRun with mpv mocked and feed the
playlist it writes to the real browser.lua with a mocked mp, then check that each
video is one entry and that selecting it hands the full path to mpv.

browser.lua needs a Lua runtime. The tests use lupa when it is installed, or a
lua interpreter on PATH, and skip when neither is there.
"""

import os
import re
import shutil
import stat
import subprocess
import tempfile
import unittest
from pathlib import Path

try:
    import lupa
except ImportError:
    lupa = None

REPO = Path(__file__).resolve().parent.parent.parent
APP = REPO / "apps" / "video-player"

# The fixtures from issue #2: six controls and the newline cases.
FIXTURES = [
    "plain.mp4",
    "with spaces.mp4",
    "café😀.mp4",
    "UPPER.MP4",
    "tab\tname.mp4",
    "carriage\rreturn.mp4",
    "vacaciones\n2026.mp4",
    "multi\n\n\nbreak.mp4",
    "\nleading.mp4",
    "crlf\r\nname.mp4",
    "parent\nnewline/clip.mp4",
    "mixed/normal.mp4",
    "mixed/mixed\nname.mp4",
]

# Runs browser.lua with a mock mp, then presses Ok on every entry in turn. The
# output is hex-encoded so paths and OSD text survive line feeds unchanged.
DRIVER = r"""
local browser, playlist, outfile, steps = arg[1], arg[2], arg[3], tonumber(arg[4])
local loads, osds, bindings = {}, {}, {}
local last_path = "/fake/playing"
local mock = {}
function mock.get_opt(name)
    if name == "browser-list" then return playlist end
end
function mock.set_osd_ass(w, h, text)
    if text ~= "" then osds[#osds + 1] = text end
end
function mock.set_property_bool() end
function mock.get_property(name)
    if name == "path" then return last_path end
    return nil
end
function mock.get_property_osd() return "0" end
function mock.commandv(cmd, ...)
    if cmd == "loadfile" then
        local file = ...
        loads[#loads + 1] = tostring(file)
        last_path = file
    end
end
function mock.add_forced_key_binding(key, name, fn, opts) bindings[name] = fn end
function mock.register_event() end
function mock.osd_message() end
package.preload["mp"] = function() return mock end
dofile(browser)
for _ = 1, (steps or 0) do
    if bindings["enter"] then bindings["enter"]() end
    if bindings["list"] then bindings["list"]() end
    if bindings["down"] then bindings["down"]() end
end
local function hex(s)
    return (s:gsub(".", function(c) return string.format("%02x", c:byte()) end))
end
local out = {"LOADS " .. tostring(#loads)}
for _, v in ipairs(loads) do out[#out + 1] = "LOAD " .. hex(v) end
for _, v in ipairs(osds) do out[#out + 1] = "OSD " .. hex(v) end
local fd = assert(io.open(outfile, "wb"))
fd:write(table.concat(out, "\n"))
fd:close()
"""


def label_of(path):
    name = path.rsplit("/", 1)[-1]
    return re.sub(r"[\r\n]+", " ", name)


def lua_available():
    if lupa is not None:
        return True
    return any(shutil.which(name) for name in ("lua", "lua5.4", "lua5.3", "lua5.1", "luajit"))


class VideoPlayerPlaylist(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="flipctl-video-test-"))
        self.root = self.tmp / "home"
        for rel in FIXTURES:
            path = self.root / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(b"\x00\x00\x00\x18ftypmp42")

        self.bin = self.tmp / "bin"
        self.bin.mkdir()
        self.mpv_args = self.tmp / "mpv-args"
        mock_mpv = self.bin / "mpv"
        mock_mpv.write_text('#!/bin/sh\nprintf \'%s\\n\' "$@" > "$MOCK_MPV_ARGS"\n')
        mock_mpv.chmod(mock_mpv.stat().st_mode | stat.S_IXUSR)

        self.driver = self.tmp / "driver.lua"
        self.driver.write_text(DRIVER)

    def tearDown(self):
        shutil.rmtree(self.tmp)

    def run_apprun(self):
        work = self.tmp / "work"
        work.mkdir()
        env = os.environ.copy()
        env["PATH"] = str(self.bin) + os.pathsep + env.get("PATH", "")
        env["MOCK_MPV_ARGS"] = str(self.mpv_args)
        subprocess.run([str(APP / "AppRun"), str(self.root)], cwd=work, env=env, check=True)
        args = self.mpv_args.read_text().splitlines()
        opts = [arg for arg in args if arg.startswith("--script-opts=browser-list=")]
        self.assertEqual(len(opts), 1, args)
        playlist = Path(opts[0].split("=", 2)[2])
        self.assertTrue(playlist.is_file(), playlist)
        return playlist.read_bytes()

    def run_browser(self, playlist_bytes, steps):
        playlist = self.tmp / "playlist-under-test"
        playlist.write_bytes(playlist_bytes)
        outfile = self.tmp / "driver-out"
        if outfile.exists():
            outfile.unlink()
        if lupa is not None:
            lua = lupa.LuaRuntime(unpack_returned_tuples=True)
            # Python lists are 0-based; the Lua driver reads arg[1..4].
            lua.globals().arg = [
                "driver", str(APP / "browser.lua"), str(playlist), str(outfile), str(steps)
            ]
            lua.execute(DRIVER)
        else:
            interp = next(
                shutil.which(name)
                for name in ("lua", "lua5.4", "lua5.3", "lua5.1", "luajit")
                if shutil.which(name)
            )
            subprocess.run(
                [interp, str(self.driver), str(APP / "browser.lua"),
                 str(playlist), str(outfile), str(steps)],
                check=True,
            )
        loads, osds, expected_loads = [], [], None
        for line in outfile.read_text().splitlines():
            tag, rest = line.split(" ", 1)
            if tag == "LOAD":
                loads.append(bytes.fromhex(rest).decode())
            elif tag == "OSD":
                osds.append(bytes.fromhex(rest).decode())
            else:
                self.assertEqual(tag, "LOADS")
                expected_loads = int(rest)
        self.assertEqual(expected_loads, len(loads))
        return loads, osds

    def require_lua(self):
        if not lua_available():
            self.skipTest("no Lua runtime (install lupa or lua)")

    def expected_paths(self):
        return [str(self.root / rel) for rel in FIXTURES]

    def test_apprun_writes_one_nul_terminated_record_per_fixture(self):
        data = self.run_apprun()
        self.assertTrue(data.endswith(b"\0"))
        records = [part.decode() for part in data.split(b"\0")[:-1]]
        self.assertEqual(len(records), len(FIXTURES))
        self.assertEqual(set(records), set(self.expected_paths()))

    def test_every_fixture_is_one_entry_and_loads_its_full_path(self):
        self.require_lua()
        data = self.run_apprun()
        loads, osds = self.run_browser(data, len(FIXTURES))

        self.assertEqual(len(loads), len(FIXTURES))
        self.assertEqual(len(set(loads)), len(FIXTURES))
        self.assertEqual(set(loads), set(self.expected_paths()))

        rows = (144 - 16 - 4) // 15
        shown = "\n".join(osds)
        self.assertNotIn("\r", shown)
        for frame in osds:
            with self.subTest(frame=frame[:60]):
                # Ground, counter, one line per visible row and the selected
                # row's bar. A line feed in a label would add lines to the frame.
                self.assertEqual(len(frame.split("\n")), 2 + rows + 1)
        for path in self.expected_paths():
            with self.subTest(label=label_of(path)):
                self.assertIn("}> " + label_of(path), shown)

    def test_last_record_without_trailing_nul(self):
        self.require_lua()
        first, second = str(self.root / "plain.mp4"), str(self.root / "with spaces.mp4")
        loads, _ = self.run_browser((first + "\0" + second).encode(), 2)
        self.assertEqual(loads, [first, second])

    def test_empty_list(self):
        self.require_lua()
        for data in (b"", b"\0"):
            with self.subTest(data=data):
                loads, osds = self.run_browser(data, 0)
                self.assertEqual(loads, [])
                self.assertTrue(any("No videos found." in frame for frame in osds))

    def test_label_cleans_line_breaks_and_keeps_tab(self):
        self.require_lua()
        paths = [
            str(self.root / "vacaciones\n2026.mp4"),
            str(self.root / "multi\n\n\nbreak.mp4"),
            str(self.root / "crlf\r\nname.mp4"),
            str(self.root / "tab\tname.mp4"),
        ]
        data = "\0".join(paths).encode()
        loads, osds = self.run_browser(data, len(paths))
        self.assertEqual(loads, paths)
        shown = "\n".join(osds)
        for path in paths:
            self.assertIn("}> " + label_of(path), shown)
        self.assertNotIn("\r", shown)
        self.assertIn("}> tab\tname.mp4", shown)


if __name__ == "__main__":
    unittest.main()
