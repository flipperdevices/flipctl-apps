"""Run the Video Player picker with mpv's keys and display stubbed out."""

import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


APP = Path(__file__).resolve().parents[2] / "apps" / "video-player"

# AppRun discovers the files and hands the playlist to this stand-in for mpv.
PLAYER = r"""#!/usr/bin/env lua
local keys, screen, loaded = {}, nil, nil
package.loaded.mp = {
    get_opt = function() return "playlist" end,
    set_osd_ass = function(w, h, text) screen = text end,
    set_property_bool = function() end,
    register_event = function() end,
    add_forced_key_binding = function(key, name, fn) keys[key] = fn end,
    commandv = function(cmd, path, mode)
        assert(cmd == "loadfile" and mode == "replace")
        loaded = path
    end,
}
dofile(os.getenv("APPDIR") .. "/browser.lua")
assert(not loaded)
assert(screen:find("\\q2", 1, true))
for i = 1, tonumber(os.getenv("ROWS")) do
    local label = assert(screen:match("}> ([^\n]+)"))
    keys.ENTER()
    print(label .. "\t" .. loaded)
    keys.z()
    keys.DOWN()
end
"""


@unittest.skipUnless(shutil.which("lua"), "needs Lua")
class VideoPicker(unittest.TestCase):
    def test_labels_and_playback(self):
        long = "a" * 45
        self.check_rows([
            (r"Back\N/clip.mp4", "Back\\\u2060N/clip.mp4"),
            ("backup/clip.mp4", "backup/clip.mp4"),
            ("clip.mp4", "./clip.mp4"),
            ("east/trip/clip.mp4", "east/trip/clip.mp4"),
            ("unique.mp4", "unique.mp4"),
            ("west/trip/clip.mp4", "west/trip/clip.mp4"),
            ("x/" + long + "1/movie.mp4", ".." + "a" * 23 + "1/movie.mp4"),
            ("y/" + long + "2/movie.mp4", ".." + "a" * 23 + "2/movie.mp4"),
        ])

    def test_folder_hints_leave_room_for_the_filename(self):
        self.check_rows([
            (f"Family Holiday December {year}/Christmas-{n}.mp4",
             f"..December {year}/Christmas-{n}.mp4")
            for year in (2025, 2026) for n in ("01", "02")
        ])

    def test_episode_numbers_survive_shortening(self):
        self.check_rows([
            (f"The Great British Bake Off S12E{n} 1080p.mkv",
             f".. British Bake Off S12E{n} 1080p.mkv")
            for n in ("01", "02", "05")
        ])

        self.check_rows([
            (f"Some.Long.Show.Name.2024.S01E{n}.1080p.WEB.x264.mkv",
             f"..ame.2024.S01E{n}.1080p.WEB.x264.mkv")
            for n in ("01", "02")
        ])

    def test_numbered_copies_keep_the_episode_number(self):
        self.check_rows([
            (f"Disk {disk}/Season 1/The Great British Bake Off S12E{n} 1080p.mkv",
             f"{i}: ..ason 1/..e Off S12E{n} 1080p.mkv")
            for i, (disk, n) in enumerate(
                [("A", "01"), ("A", "02"), ("B", "01"), ("B", "02")], 1)
        ])

    def test_copies_and_originals_keep_episode_numbers(self):
        self.check_rows([
            (f"{prefix}The Great British Bake Off S12E{n} 1080p.mkv",
             f"{i}: ..itish Bake Off S12E{n} 1080p.mkv")
            for i, (prefix, n) in enumerate(
                [("Copy of ", "01"), ("Copy of ", "02"), ("", "01"), ("", "02")], 1)
        ])

    def test_shortened_collisions_and_unicode(self):
        album = "旅行" * 12
        self.check_rows([
            ("A " + album + "/clip.mp4", "1: .." + "行" + "旅行" * 5 + "/clip.mp4"),
            ("B " + album + "/clip.mp4", "2: .." + "行" + "旅行" * 5 + "/clip.mp4"),
            ("映" * 22 + "-001.mp4", "映" * 13 + "..-001.mp4"),
        ])

    def check_rows(self, cases):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "videos"
            for path, _ in cases:
                (root / path).parent.mkdir(parents=True, exist_ok=True)
                (root / path).touch()
            player = Path(tmp) / "mpv"
            player.write_text(PLAYER)
            player.chmod(0o755)
            env = dict(os.environ, PATH=tmp + os.pathsep + os.environ["PATH"],
                       APPDIR=str(APP), LC_ALL="C", ROWS=str(len(cases)))
            output = subprocess.check_output(
                [APP / "AppRun", root], cwd=tmp, env=env, text=True)
            self.assertEqual(output.splitlines(),
                             [f"{label}\t{root / path}" for path, label in cases])
