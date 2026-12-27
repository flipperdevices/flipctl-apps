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
        cases = [
            (r"Back\N/clip.mp4", "Back\\\u2060N/clip.mp4"),
            ("backup/clip.mp4", "backup/clip.mp4"),
            ("clip.mp4", "./clip.mp4"),
            ("east/trip/clip.mp4", "east/trip/clip.mp4"),
            ("unique.mp4", "unique.mp4"),
            ("west/trip/clip.mp4", "west/trip/clip.mp4"),
            ("x/" + long + "1/movie.mp4", "7: " + long + "1/movie.mp4"),
            ("y/" + long + "2/movie.mp4", "8: " + long + "2/movie.mp4"),
        ]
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
