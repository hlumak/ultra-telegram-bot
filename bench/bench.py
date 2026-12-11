#!/usr/bin/env python3
"""Measures what the bot costs a server: memory, threads and CPU time.

It runs the real release binary against a mock Bot API on localhost, with
stand-ins for yt-dlp and friends, so nothing touches Telegram or the sites:

    cargo build --release
    python3 bench/bench.py target/release/ultra-potuzhniy-bot

Three things are measured:

  idle       the bot waiting in a long poll: what it costs all day long
  chatter    a burst of ordinary group messages, a few of them commands
  downloads  links posted at once; each "download" is a file of --video-mb
             that the bot then uploads to the mock

Linux only: the numbers come from /proc. Needs nothing but Python 3.
MTProto (/tag_all) is not covered: it cannot run without real credentials.
"""

import argparse
import collections
import json
import os
import signal
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

GROUP = -1001234567890
CHATTER = [
    "Привіт усім, як справи?",
    "ок",
    "Хто сьогодні йде на тренування? Я буду десь о сьомій, якщо встигну з роботи.",
    "глянь https://www.youtube.com/watch?v=dQw4w9WgXcQ це топ",
    "ахахах 😂😂😂",
    "https://www.instagram.com/someone/",
    "/start@SomeOtherBot",
    "Нагадую: завтра зустріч о 10:00. Принесіть, будь ласка, документи, "
    "про які ми говорили минулого тижня, і не запізнюйтесь, бо зал заброньовано лише на годину.",
    "+",
    "tiktok.com instagram.com pinterest.com — усе підтримується?",
]
COMMANDS = ["/rmkb", "/about", "/tag_all_without_msg"]
# One chat message in this many is a command the bot answers.
COMMAND_EVERY = 100

FAKE_YT_DLP = """#!/bin/sh
# A stand-in for yt-dlp: "downloads" the video the benchmark prepared.
out=""
while [ $# -gt 0 ]; do
  case "$1" in
    --update) echo "yt-dlp is up to date (bench)"; exit 0 ;;
    --output) out="$2"; shift ;;
  esac
  shift
done
[ -n "$out" ] || exit 0
cp "$BENCH_VIDEO" "$(printf '%s' "$out" | sed 's/%(ext)s/mp4/')"
cat "$BENCH_INFO"
"""


class Api:
    """The state of the mock Bot API."""

    def __init__(self):
        self.changed = threading.Condition()
        self.updates = collections.deque()
        self.next_update = 1
        self.next_message = 1
        self.calls = collections.Counter()
        self.waiting_polls = 0
        self.uploaded = 0

    def post(self, text):
        with self.changed:
            self.updates.append({
                "update_id": self.next_update,
                "message": {
                    "message_id": self.next_update,
                    "from": {
                        "id": 1000 + self.next_update % 50,
                        "is_bot": False,
                        "first_name": "Учасник",
                        "username": f"user_{self.next_update % 50}",
                        "language_code": "uk",
                    },
                    "chat": {"id": GROUP, "title": "Bench", "type": "supergroup"},
                    "date": int(time.time()),
                    "text": text,
                },
            })
            self.next_update += 1
            self.changed.notify_all()

    def wait(self, done, timeout):
        """Waits until the bot has taken every update and `done()` holds."""
        deadline = time.monotonic() + timeout
        with self.changed:
            while self.updates or not self.waiting_polls or not done():
                left = deadline - time.monotonic()
                if left <= 0:
                    raise TimeoutError(f"the bot did not finish: {dict(self.calls)}")
                self.changed.wait(min(left, 0.5))

    def message(self, chat_id):
        self.next_message += 1
        return {
            "message_id": self.next_message,
            "date": int(time.time()),
            "chat": {"id": chat_id or GROUP, "type": "supergroup"},
        }


def handler_for(api):
    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"
        # One write per answer; two would wait on each other for 40 ms (Nagle).
        wbufsize = 1 << 16

        def log_message(self, *_):
            pass

        def do_POST(self):
            method = self.path.rsplit("/", 1)[-1]
            is_json = "json" in self.headers.get("Content-Type", "")
            body = self.read_body(keep=is_json)
            params = json.loads(body) if is_json and body else {}

            if method == "getUpdates":
                result = self.updates(params)
            elif method == "getMe":
                # Every flag the client insists on; all of them off except the obvious.
                flags = (
                    "can_join_groups can_read_all_group_messages supports_guest_queries "
                    "supports_inline_queries needs_inline_query_location can_connect_to_business "
                    "has_main_web_app has_topics_enabled allows_users_to_create_topics "
                    "has_topic_sidebar can_manage_bots supports_join_request_queries"
                )
                result = {"id": 1, "is_bot": True, "first_name": "Bench", "username": "bench_bot"}
                result.update(dict.fromkeys(flags.split(), False))
            elif method in ("setMyCommands", "sendChatAction"):
                result = True
            elif method == "sendMediaGroup":
                result = [api.message(params.get("chat_id"))]
            else:
                result = api.message(params.get("chat_id"))

            with api.changed:
                api.calls[method] += 1
                api.changed.notify_all()
            reply = json.dumps({"ok": True, "result": result}).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(reply)))
            self.end_headers()
            self.wfile.write(reply)

        def updates(self, params):
            timeout = params.get("timeout", 0)
            with api.changed:
                if timeout and not api.updates:
                    api.waiting_polls += 1
                    api.changed.notify_all()
                    api.changed.wait_for(lambda: api.updates, timeout)
                    api.waiting_polls -= 1
                batch = [api.updates.popleft() for _ in range(min(100, len(api.updates)))]
            return batch

        def read_body(self, keep):
            kept = []

            def consume(size):
                while size:
                    piece = self.rfile.read(min(size, 1 << 16))
                    if not piece:
                        raise ConnectionError("the request body ended early")
                    size -= len(piece)
                    if keep:
                        kept.append(piece)
                    else:
                        api.uploaded += len(piece)

            if "chunked" in self.headers.get("Transfer-Encoding", "").lower():
                while True:
                    size = int(self.rfile.readline().split(b";")[0].strip() or b"0", 16)
                    if not size:
                        while self.rfile.readline() not in (b"\r\n", b"\n", b""):
                            pass
                        break
                    consume(size)
                    self.rfile.readline()
            else:
                consume(int(self.headers.get("Content-Length") or 0))
            return b"".join(kept)

    return Handler


class Process:
    """Reads the cost of a running process from /proc."""

    TICK = os.sysconf("SC_CLK_TCK")

    def __init__(self, pid):
        self.proc = Path("/proc") / str(pid)
        self.peak_rss = 0
        self.peak_threads = 0
        threading.Thread(target=self.sample, daemon=True).start()

    def status(self):
        fields = {}
        for line in (self.proc / "status").read_text().splitlines():
            name, _, value = line.partition(":")
            if name in ("VmRSS", "RssAnon", "Threads"):
                fields[name] = int(value.split()[0])
        return fields

    def cpu_ms(self):
        # Fields 14 and 15, counted after the command name, which may hold spaces.
        stat = (self.proc / "stat").read_text().rsplit(")", 1)[1].split()
        return (int(stat[11]) + int(stat[12])) * 1000 / self.TICK

    def sample(self):
        while True:
            try:
                status = self.status()
            except OSError:
                return
            self.peak_rss = max(self.peak_rss, status.get("VmRSS", 0))
            self.peak_threads = max(self.peak_threads, status.get("Threads", 0))
            time.sleep(0.02)

    def phase(self, work):
        """Runs `work` and returns what the process spent on it."""
        self.peak_rss = self.peak_threads = 0
        cpu, started = self.cpu_ms(), time.monotonic()
        work()
        wall = time.monotonic() - started
        time.sleep(0.3)
        return {
            "wall_s": round(wall, 2),
            "cpu_ms": round(self.cpu_ms() - cpu),
            "peak_rss_mb": mb(self.peak_rss),
            "peak_threads": self.peak_threads,
        }

    def resting(self):
        status = self.status()
        return {
            "rss_mb": mb(status["VmRSS"]),
            "private_mb": mb(status["RssAnon"]),
            "threads": status["Threads"],
        }


def mb(kilobytes):
    return round(kilobytes / 1024, 1)


def prepare(root, video_mb):
    """Lays out the folders the bot expects, with stand-ins for the tools."""
    libs = root / "libs"
    tools = libs / "python" / "bin"
    tools.mkdir(parents=True)
    for path, script in [
        (tools / "yt-dlp", FAKE_YT_DLP),
        (tools / "gallery-dl", "#!/bin/sh\nexit 1\n"),
        (tools / "python", "#!/bin/sh\nexit 0\n"),
        (libs / "ffmpeg", "#!/bin/sh\nexit 0\n"),
    ]:
        path.write_text(script)
        path.chmod(0o755)
    # A fresh stamp: the bot must not try to update the stand-ins.
    (libs / ".yt-dlp-updated").touch()

    video = root / "video.mp4"
    video.write_bytes(os.urandom(1 << 20) * video_mb)
    # About what yt-dlp prints for a TikTok video: a long line of JSON.
    info = root / "info.json"
    formats = [{"format_id": f"f{n}", "url": "https://cdn.example/" + "x" * 400} for n in range(120)]
    info.write_text(json.dumps(
        {"id": "1", "width": 576, "height": 1024, "duration": 21.03, "formats": formats}) + "\n")
    return {"BENCH_VIDEO": str(video), "BENCH_INFO": str(info)}


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("binary", type=Path)
    parser.add_argument("--chatter", type=int, default=20000, help="messages in the burst")
    parser.add_argument("--downloads", type=int, default=12, help="links posted at once")
    parser.add_argument("--video-mb", type=int, default=20, help="size of each download")
    parser.add_argument("--env", action="append", default=[], metavar="KEY=VALUE",
                        help="extra environment for the bot; may be repeated")
    parser.add_argument("--json", type=Path, help="also write the results to this file")
    args = parser.parse_args()
    if not Path("/proc/self/status").exists():
        sys.exit("this benchmark reads /proc, so it needs Linux")

    api = Api()
    server = ThreadingHTTPServer(("127.0.0.1", 0), handler_for(api))
    server.daemon_threads = True
    threading.Thread(target=server.serve_forever, daemon=True).start()

    with tempfile.TemporaryDirectory(prefix="bot-bench-") as root:
        root = Path(root)
        env = {
            "PATH": os.environ["PATH"],
            "BOT_TOKEN": "1:bench",
            "BOT_API_URL": f"http://127.0.0.1:{server.server_address[1]}",
            "DATA_DIR": str(root / "data"),
            "LIBS_DIR": str(root / "libs"),
            "RUST_LOG": "warn",
            **prepare(root, args.video_mb),
            **dict(pair.split("=", 1) for pair in args.env),
        }
        started = time.monotonic()
        bot = subprocess.Popen([args.binary.resolve()], cwd=root, env=env)
        try:
            results = measure(api, bot, args, started)
        finally:
            if bot.poll() is None:
                bot.kill()

    results["binary_mb"] = round(args.binary.stat().st_size / 2**20, 1)
    report(results)
    if args.json:
        args.json.write_text(json.dumps(results, indent=2) + "\n")


def measure(api, bot, args, started):
    for _ in range(120):
        if bot.poll() is not None:
            sys.exit("the bot exited before it started polling")
        try:
            api.wait(lambda: True, 0.5)
            break
        except TimeoutError:
            continue
    else:
        sys.exit("the bot did not start polling within a minute")
    startup = time.monotonic() - started
    process = Process(bot.pid)
    time.sleep(3)
    results = {"startup_s": round(startup, 2), "idle": process.resting()}

    def chatter():
        replies = api.calls["sendMessage"] + (args.chatter + COMMAND_EVERY - 1) // COMMAND_EVERY
        for index in range(args.chatter):
            if index % COMMAND_EVERY == 0:
                api.post(COMMANDS[index // COMMAND_EVERY % len(COMMANDS)])
            else:
                api.post(CHATTER[index % len(CHATTER)])
        api.wait(lambda: api.calls["sendMessage"] >= replies, 300)

    def downloads():
        for index in range(args.downloads):
            api.post(f"дивіться https://vm.tiktok.com/ZMbench{index}/")
        api.wait(lambda: api.calls["sendVideo"] >= args.downloads, 600)

    results["chatter"] = process.phase(chatter)
    results["chatter"]["messages"] = args.chatter
    results["chatter"]["cpu_us_per_message"] = round(
        results["chatter"]["cpu_ms"] * 1000 / max(args.chatter, 1), 1)
    results["downloads"] = process.phase(downloads)
    results["downloads"]["uploaded_mb"] = round(api.uploaded / 2**20)

    time.sleep(3)
    results["after"] = process.resting()
    stopping = time.monotonic()
    bot.send_signal(signal.SIGTERM)
    bot.wait(30)
    results["shutdown_s"] = round(time.monotonic() - stopping, 2)
    return results


def report(results):
    idle, chatter, downloads, after = (results[key] for key in ("idle", "chatter", "downloads", "after"))
    print(f"""
binary               {results['binary_mb']} MB
startup              {results['startup_s']} s
idle                 {idle['rss_mb']} MB resident ({idle['private_mb']} MB private), {idle['threads']} threads
chatter              {chatter['messages']} messages in {chatter['wall_s']} s, {chatter['cpu_ms']} ms of CPU \
({chatter['cpu_us_per_message']} µs each), peak {chatter['peak_rss_mb']} MB, {chatter['peak_threads']} threads
downloads            {downloads['uploaded_mb']} MB uploaded in {downloads['wall_s']} s, {downloads['cpu_ms']} ms of CPU, \
peak {downloads['peak_rss_mb']} MB, {downloads['peak_threads']} threads
idle afterwards      {after['rss_mb']} MB resident ({after['private_mb']} MB private), {after['threads']} threads
shutdown             {results['shutdown_s']} s""")


if __name__ == "__main__":
    main()
