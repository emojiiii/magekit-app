"""Offline contract tests, plus real FFmpeg remux/cancellation tests when installed."""
import importlib.util
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile
import textwrap
import time
import unittest
from unittest.mock import Mock, patch
import zipfile

ROOT = Path(__file__).resolve().parents[1]
SOURCE = ROOT / "src" / "streamlink_worker.py"


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


worker = load("magekit_streamlink_worker", SOURCE)
bundler = load("magekit_uv_bundler", ROOT / "build_support" / "bundle_uv.py")


class ContractTests(unittest.TestCase):
    def test_douyu_resolves_mobile_and_topic_aliases_before_loading_the_plugin(self):
        for url in ("https://m.douyu.com/6657?dyshid=abc",
                    "https://www.douyu.com/topic/6657?dyshid=abc",
                    "https://www.douyu.com/topic/game?rid=6657&dyshid=abc"):
            with self.subTest(url=url):
                session = Mock()
                plugin_url = "https://www.douyu.com/6979222?dyshid=abc"
                session.http.get.return_value.text = 'player.getLegacyFirstStream({ roomID: 6979222, nonce: "xyz" })'
                session.resolve_url.return_value = ("douyu", Mock(), plugin_url)
                with patch.object(worker, "make_session", return_value=session):
                    worker.resolve({"url": url})
                session.http.get.assert_called_once_with("https://www.douyu.com/6657", headers={"Referer": "https://www.douyu.com/6657"})
                session.resolve_url.assert_called_once_with(plugin_url, follow_redirect=False)

    def test_douyu_numeric_alias_without_a_player_does_not_fall_back_to_another_room(self):
        session = Mock()
        session.http.get.return_value.text = '<a href="https://www.douyu.com/6979222">Recommended room</a>'
        with patch.object(worker, "make_session", return_value=session):
            with self.assertRaises(worker.DouyuRoomError):
                worker.resolve({"url": "https://www.douyu.com/6657"})
        session.resolve_url.assert_not_called()
        session.http.close.assert_called_once()

    def test_douyu_status_probe_distinguishes_live_offline_and_replay_without_fetching_streams(self):
        for show_status, loop, expected in ((1, 0, "Live"), ("2", 0, "Offline"), ("1", "1", "Playback")):
            with self.subTest(status=expected):
                session = Mock()
                plugin = Mock(session=session, match={"rid": "6979222"}, url="https://www.douyu.com/6979222")
                session.http.get.return_value.json.return_value = {"room": {
                    "show_status": show_status, "videoLoop": loop, "room_id": 6979222,
                    "nickname": "Streamer", "room_name": "Title",
                }}
                with patch.object(worker, "resolve", return_value=(session, "douyu", plugin)), \
                     patch.object(worker, "plugin_streams") as streams, patch.object(worker, "emit") as emit:
                    worker.probe({"url": "https://m.douyu.com/6657", "status_only": True, "fetch_cover": False})
                streams.assert_not_called()
                self.assertEqual(emit.call_args.kwargs["room"]["status"], expected)
                self.assertEqual(emit.call_args.kwargs["room"]["room_id"], "6979222")

    def test_douyu_missing_media_in_a_live_room_is_a_source_failure(self):
        session = Mock()
        plugin = Mock(session=session, match={"rid": "6979222"}, url="https://www.douyu.com/6979222")
        session.http.get.return_value.json.return_value = {"room": {"show_status": 1, "room_id": 6979222}}
        with patch.object(worker, "resolve", return_value=(session, "douyu", plugin)), \
             patch.object(worker, "plugin_streams", return_value={}), patch.object(worker, "signal"), \
             patch("sys.stderr", new_callable=io.StringIO) as stderr:
            self.assertEqual(worker.pull({"url": plugin.url}), worker.FAILED)
            event = json.loads(stderr.getvalue().removeprefix("MAGEKIT_ERROR:"))
            self.assertEqual(event["stage"], "select")
            self.assertEqual(event["exception"], "DouyuRoomError")

    def test_cookie_domain_boundary(self):
        self.assertTrue(worker.matching_domain("play.sooplive.co.kr", "sooplive.co.kr"))
        self.assertFalse(worker.matching_domain("sooplive.co.kr.evil.test", "sooplive.co.kr"))
        self.assertFalse(worker.matching_domain("evilsooplive.co.kr", "sooplive.co.kr"))

    def test_soop_aliases_follow_the_auth_domain_within_soop(self):
        self.assertEqual(worker.cookie_scope("play.sooplive.co.kr", "sooplive"), "sooplive.co.kr")
        self.assertEqual(worker.cookie_scope("play.sooplive.com", "sooplive"), "sooplive.com")
        self.assertIsNone(worker.cookie_scope("play.sooplive.com.invalid", "sooplive"))
        self.assertIsNone(worker.cookie_scope("play.sooplive.co.kr", "sooplive.com"))
        self.assertEqual(worker.cookie_scope("play.sooplive.com", "sooplive.com"), "sooplive.com")

    def test_cookie_configuration_url_scope(self):
        self.assertEqual(worker.cookie_scope("live.bilibili.com", "https://bilibili.com/"), "bilibili.com")
        self.assertIsNone(worker.cookie_scope("live.bilibili.com", "https://bilibili.com/path"))

    def test_cookie_newlines_rejected_and_equals_preserved(self):
        self.assertEqual(list(worker.cookie_pairs("token=a=b==; broken; bad name=x; x=a\r\nb")), [("token", "a=b==")])

    def test_hls_segments_stream_while_downloading_only_for_soop(self):
        for name, url in (("soop", "https://play.sooplive.com/streamer"),
                          ("twitch", "https://www.twitch.tv/streamer")):
            with self.subTest(plugin=name):
                session = Mock()
                session.resolve_url.return_value = (name, Mock(), url)
                with patch.object(worker, "make_session", return_value=session):
                    worker.resolve({"url": url})
                if name == "soop":
                    session.set_option.assert_called_once_with("hls-segment-stream-data", True)
                else:
                    session.set_option.assert_not_called()

    def test_quality_selection_and_fallback(self):
        low, high, best = object(), object(), object()
        streams = {"360p": low, "720p": high, "1080p": best, "best": best, "worst": low}
        self.assertIs(worker.choose_stream(streams, "High"), high)
        self.assertIs(worker.choose_stream(streams, "Original"), best)
        self.assertIs(worker.choose_stream(streams, "Low"), low)
        self.assertIsNone(worker.choose_stream({}, "High"))
        self.assertIs(worker.choose_stream({"live": best, "best": best}, "High"), best)

    def test_mp4_is_a_muxer_not_a_file_extension(self):
        args = worker.mux_args("ffmpeg", "/tmp/output.mp4", "mp4")
        self.assertEqual(args[-3:], ["-f", "mp4", "/tmp/output.mp4"])
        self.assertIn("+frag_keyframe+default_base_moof", args)
        self.assertIn("copy", args)
        with self.assertRaises(ValueError):
            worker.mux_args("ffmpeg", "x.m3u8", "m3u8")

    def test_worker_reexecutes_the_script_by_path(self):
        self.assertEqual(worker.worker_command(), [sys.executable, "-I", "-u", str(SOURCE)])

    def test_target_mapping_is_not_host_architecture(self):
        self.assertEqual(bundler.TARGETS["aarch64-apple-darwin"], "aarch64-apple-darwin")
        self.assertEqual(bundler.TARGETS["x86_64-unknown-linux-gnu"], "x86_64-unknown-linux-musl")

    def test_archive_extracts_only_executable_without_traversal(self):
        buffer = io.BytesIO()
        with tarfile.open(fileobj=buffer, mode="w:gz") as archive:
            info = tarfile.TarInfo("../../uv")
            info.size = 6
            archive.addfile(info, io.BytesIO(b"binary"))
        self.assertEqual(bundler.binary_from_archive(buffer.getvalue(), False), b"binary")
        buffer = io.BytesIO()
        with zipfile.ZipFile(buffer, "w") as archive:
            archive.writestr("dir/uv.exe", b"windows")
        self.assertEqual(bundler.binary_from_archive(buffer.getvalue(), True), b"windows")

    def test_archive_rejects_ambiguous_executables(self):
        buffer = io.BytesIO()
        with zipfile.ZipFile(buffer, "w") as archive:
            archive.writestr("first/uv.exe", b"a")
            archive.writestr("second/uv.exe", b"b")
        with self.assertRaises(ValueError):
            bundler.binary_from_archive(buffer.getvalue(), True)


@unittest.skipUnless(shutil.which("ffmpeg") and shutil.which("ffprobe"), "FFmpeg/ffprobe not installed")
class MediaPipelineTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.fixture = self.root / "fixture.ts"
        subprocess.run([shutil.which("ffmpeg"), "-hide_banner", "-loglevel", "error", "-f", "lavfi",
                        "-i", "testsrc2=size=160x90:rate=15", "-f", "lavfi", "-i", "sine=frequency=440",
                        "-t", "3", "-c:v", "libx264", "-preset", "ultrafast", "-c:a", "aac", "-f", "mpegts",
                        str(self.fixture)], check=True, timeout=15)
        package = self.root / "streamlink"
        package.mkdir()
        self.worker_path = self.root / "worker.py"
        self.worker_path.write_text(
            f"import sys; sys.path.insert(0, {str(self.root)!r})\n" + SOURCE.read_text(encoding="utf-8"),
            encoding="utf-8",
        )
        (package / "exceptions.py").write_text(
            "class NoPluginError(Exception): pass\nclass NoStreamsError(Exception): pass\n",
            encoding="utf-8",
        )
        (package / "__init__.py").write_text(textwrap.dedent('''
            import io, time
            from pathlib import Path
            from types import SimpleNamespace
            ROOT = Path(__file__).parent.parent
            class Jar:
                def set(self, *a, **kw): pass
            class Stream:
                def open(self):
                    data = (ROOT / "fixture.ts").read_bytes()
                    if (ROOT / "continuous").exists():
                        class Loop:
                            def read(self, size):
                                time.sleep(0.05)
                                return data
                            def close(self): pass
                        return Loop()
                    return io.BytesIO(data)
            class Plugin:
                id, author, title = "room", "author", "title"
                def __init__(self, session, url, options): pass
                def streams(self):
                    counter = ROOT / "counter"
                    number = int(counter.read_text()) + 1 if counter.exists() else 1
                    counter.write_text(str(number))
                    if (ROOT / "error").exists():
                        raise RuntimeError("network error with SECRET_TOKEN=do-not-leak")
                    sessions = int((ROOT / "sessions").read_text()) if (ROOT / "sessions").exists() else 1
                    if number > sessions and not (ROOT / "continuous").exists():
                        return {}
                    stream = Stream()
                    return {"720p": stream, "best": stream, "worst": stream}
            class Streamlink:
                def __init__(self, *a):
                    self.http = SimpleNamespace(cookies=Jar(), headers={}, timeout=10, close=lambda: None)
                def set_option(self, *a): pass
                def resolve_url(self, url, **kw):
                    if url.startswith("https://play.sooplive.com/"):
                        from .plugins.soop import Soop
                        return "soop", Soop, url
                    return "test", Plugin, url
        '''), encoding="utf-8")

    def start_worker(self, *, soop=False, format_name="mp4", **config):
        url = "https://play.sooplive.com/room/123" if soop else "https://test.invalid/room"
        request = {"mode": "record", "url": url, "cookies": [],
                   "direct_ts": soop and format_name == "ts", "ffmpeg": shutil.which("ffmpeg"),
                   "output": str(self.root / f"output.{format_name}"),
                   "config": {"format": format_name, "quality": "Original", "headers": {},
                              "retry_count": 2, "reconnect_delay": 1, "timeout": 20, **config}}
        process = subprocess.Popen([sys.executable, "-I", "-u", str(self.worker_path)], stdin=subprocess.PIPE,
                                   stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        process.stdin.write(json.dumps(request) + "\n")
        process.stdin.flush()
        self.addCleanup(lambda: process.poll() is None and process.kill())
        return process

    def finish(self, process):
        # Keep stdin open: EOF is intentionally a stop command in the worker protocol.
        process.wait(timeout=35)
        output, errors = process.stdout.read(), process.stderr.read()
        process.stdin.close()
        process.stdout.close()
        process.stderr.close()
        events = [json.loads(line) for line in output.splitlines()]
        self.assertTrue(events, errors)
        return events, output + errors

    def test_reconnect_then_offline_finalizes_real_mp4(self):
        process = self.start_worker()
        events, _ = self.finish(process)
        self.assertEqual(events[-1]["status"], "completed", events)
        self.assertEqual((self.root / "counter").read_text(), "2")
        self.assertGreater(events[-1]["size"], 0)
        result = subprocess.run([shutil.which("ffprobe"), "-v", "error", "-show_entries", "format=format_name",
                                 "-of", "json", str(self.root / "output.mp4")], capture_output=True, text=True, check=True)
        self.assertIn("mp4", json.loads(result.stdout)["format"]["format_name"])

    def test_two_media_connections_preserve_duration(self):
        (self.root / "sessions").write_text("2")
        process = self.start_worker(retry_count=3)
        events, _ = self.finish(process)
        self.assertEqual(events[-1]["status"], "completed", events)
        self.assertEqual((self.root / "counter").read_text(), "3")
        result = subprocess.run([shutil.which("ffprobe"), "-v", "error", "-count_frames",
                                 "-show_entries", "stream=nb_read_frames:format=duration", "-of", "json",
                                 str(self.root / "output.mp4")], capture_output=True, text=True, check=True)
        details = json.loads(result.stdout)
        self.assertGreater(float(details["format"]["duration"]), 5.0, details)
        self.assertGreaterEqual(int(details["streams"][0]["nb_read_frames"]), 80, details)

    def test_stop_acknowledges_after_file_is_finalized(self):
        (self.root / "continuous").touch()
        process = self.start_worker()
        time.sleep(2)
        process.stdin.write("stop\n")
        process.stdin.flush()
        events, _ = self.finish(process)
        self.assertEqual(events[-1]["status"], "stopped", events)
        self.assertGreater(events[-1]["size"], 0)
        subprocess.run([shutil.which("ffprobe"), "-v", "error", str(self.root / "output.mp4")], check=True, timeout=5)

    def test_max_duration_completes_without_a_stop_request(self):
        (self.root / "continuous").touch()
        process = self.start_worker(max_duration=2)
        events, _ = self.finish(process)
        self.assertEqual(events[-1]["status"], "completed", events)

    def test_retry_budget_and_secret_redaction(self):
        (self.root / "error").touch()
        process = self.start_worker(retry_count=1)
        events, output = self.finish(process)
        self.assertEqual(events[-1]["status"], "error")
        self.assertEqual((self.root / "counter").read_text(), "2")
        self.assertNotIn("SECRET_TOKEN", output)
        self.assertNotIn("do-not-leak", output)

    def test_soop_original_reconnects_only_at_the_first_selected_preset(self):
        plugins = self.root / "streamlink" / "plugins"
        plugins.mkdir()
        (plugins / "soop.py").write_text(textwrap.dedent('''
            from .. import ROOT

            class SoopHLSStream:
                def __init__(self, session, url, params):
                    self.media = (ROOT / "fixture.ts").read_bytes()
                def open(self):
                    return self
                def read(self, size):
                    if not self.media:
                        raise OSError("simulated disconnect")
                    chunk, self.media = self.media[:size], self.media[size:]
                    return chunk
                def close(self):
                    pass

            class Soop:
                CHANNEL_RESULT_OK = 1
                CHANNEL_LOGIN_REQUIRED = -6
                STREAM_PASSWORD_PROTECTED = "Y"
                match = {"channel": "room", "bno": "123"}

                def __init__(self, session, url, options):
                    self.session, self.url = session, url

                def _get_channel_info(self, channel, broadcast):
                    counter = ROOT / "counter"
                    attempt = int(counter.read_text()) + 1 if counter.exists() else 1
                    counter.write_text(str(attempt))
                    original = {"name": "original", "label": "1080p"}
                    lower = {"name": "sd", "label": "360p"}
                    higher = {"name": "higher", "label": "2160p"}
                    presets = {1: [original, lower], 2: [higher, original], 3: [lower]}[attempt]
                    return 1, broadcast, "author", "title", "https://test.invalid", "cdn", "N", presets

                def _get_hls_key(self, channel, room_id, quality, password):
                    with (ROOT / "selected").open("a") as selected:
                        selected.write(quality + "\\n")
                    return 1, "fixture-aid"

                def _get_stream_info(self, *args):
                    return "https://test.invalid/live.m3u8"

                def get_option(self, *args):
                    return None
        '''), encoding="utf-8")

        for format_name in ("ts", "mp4"):
            with self.subTest(format=format_name):
                (self.root / "counter").unlink(missing_ok=True)
                (self.root / "selected").unlink(missing_ok=True)
                process = self.start_worker(soop=True, format_name=format_name, reconnect_delay=1)
                events, _ = self.finish(process)
                counter = self.root / "counter"
                self.assertTrue(counter.is_file(), events)
                self.assertEqual(counter.read_text(), "3")
                self.assertEqual((self.root / "selected").read_text().splitlines(), ["original", "original"])
                self.assertEqual(events[-1]["status"], "error", events)
                self.assertIn("首次选中的清晰度暂不可用", events[-1]["message"])
                self.assertGreater(events[-1]["size"], 0)


if __name__ == "__main__":
    unittest.main()
