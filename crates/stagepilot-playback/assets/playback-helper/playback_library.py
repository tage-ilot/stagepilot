#!/usr/bin/env python3
"""playback-library: what MultiTracks Playback knows about its songs, over HTTP (macOS, read-only).

Playback keeps its setlists, the chosen key, the current arrangement, the beat grid and a picture of every
song's waveform on the Mac that runs it. This agent reads that library (a read-only copy of Playback's own
database and the waveform pictures) and serves it as JSON to other computers on your network: setlists,
songs, key, BPM, length, sections in the order they are played, beats, tempo changes, stems, cues, and the
waveform as plain numbers re-timed to the arranged song. It never sends audio, never reads the song audio
files and never changes anything in Playback's data. The song and setlist list is only what Playback itself holds. (0.5.0: when a
request arrives and Playback's Remote Connections is off, it presses that one switch by itself; 0.5.1: it can ask macOS for the
permission that needs, as a real "Allow" window; 0.5.2: without that permission it says needs_permission at once instead of running
the script into its timeout; 0.5.3: it walks Playback's window through the accessibility API itself (seconds, not minutes) and reads
the permission afresh every time, so a grant shows without restarting it; see docs/api.md. 0.6.0: POST /lyrics-bus sets one song's Lyrics Bus
template (Edit, the song's card, MIDI Out, Lyrics Bus, the template, Update) through Playback's own screen, only while the Mac is idle and
Playback is stopped, and reads the cue events back from the database; it never writes Playback's data; see docs/playback-api.md. 0.6.1: a connection that sends nothing for 60 s is closed, so a client that went away without closing cannot hold a thread and a file for ever; on the rig 242 such connections had used up the 256 files the helper may open and every request failed with "Too many open files". 0.6.2: it can no longer run out of files: more room at start, a cap on open connections, a watchdog that cleans and, as the last step, restarts it, and a signed POST /restart. 0.7.0: POST /lyrics-bus can also change a song from one ProPresenter template to another
(`replace_template`), and never touches User Cues that hold a person's own cues. 0.7.1: it scrolls a song's settings to the Lyrics Bus row
(Playback only tells about the rows that are in view), a person's Check now may try a song again at once (`check_now`), and `recent` says for
how long and how the last try ended. Its own click no longer counts as somebody using the Mac, so a setlist is done in one go. 0.7.2: it presses
the text of a template row, not the row around it, waits for the song's name after that, and does
not press Update while the page still moves.)

With a key in config.json (0.3.0), every request except the bare /health must be signed with it (docs/api.md, "Key"); any network
path then works. Without a key it behaves as 0.2.0.

Python 3.9+ standard library only. Not affiliated with MultiTracks.

Commands:
  run                 start the agent (what the LaunchAgent runs)
  check               verify that the Playback library can be read, and print a summary
  dump WHAT           print JSON without starting the server. WHAT: health | setlists | current | latest |
                      song ID | waveform ID | beats ID | library | outputs | history
  --version           print the version
"""
import base64
import collections
import ctypes
import hashlib
import hmac
import itertools
import json
import logging
import logging.handlers
import math
import os
import plistlib
import re
import shutil
import socket
import sqlite3
import struct
import subprocess
import sys
import threading
import time
import urllib.parse
import zlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

__version__ = "0.7.2"

HOME = os.path.expanduser("~")
BUNDLE_ID = "com.multitracks.custommixplayer"
APP_SUPPORT = os.path.join(HOME, "Library", "Application Support", "PlaybackLibrary")
DEFAULT_CONFIG_PATH = os.path.join(APP_SUPPORT, "config.json")
CORE_DATA_EPOCH = 978307200  # Core Data counts seconds from 2001-01-01 UTC
FOLDER_PAIRED_FROM, FOLDER_PAIRED_TO = 13, 32    # a type-13 row whose song folder is not there is looked up as type 32 (same content id), nothing else

DEFAULTS = {
    "port": 8780,
    "bind": "",                      # "" = all interfaces, filtered by the allow-list below
    "key": "",                       # the shared key (32+ characters). When set, every request but the bare /health must be signed
    "allow_interfaces": [],          # interfaces (e.g. ["en0"]) whose address may be queried; loopback always may. With a key: an extra limit, ignored when empty
    "allowed_local_ips": [],         # extra server-side addresses that may be queried
    "allow_clients": [],             # if not empty, only these client addresses may connect (loopback always may). With a key: an extra limit
    "container": os.path.join(HOME, "Library", "Containers", BUNDLE_ID, "Data"),
    "data_dir": APP_SUPPORT,         # the read-only database copy, the waveform cache and history.jsonl
    "refresh_min_interval_s": 5.0,   # look for a changed database at most this often
    "watch_interval_s": 30.0,        # background check (keeps the history even when nobody asks)
    "history": True,                 # note every change to the key or arrangement of this week's songs
    "history_days": 10,              # ... for setlists performed within this many days of now
    "prefetch_waveforms": True,      # decode the newest setlists' waveform pictures in the background
    "prefetch_setlists": 2,
    "process_name": "Playback",
    "auto_remote": True,             # switch Playback's Allow Remote Connections on by itself (false: never touch Playback's window)
    "remote_port": 8080,             # the port Playback listens on while Remote Connections is on
    "remote_idle_s": 8.0,            # only act when nobody has touched the keyboard or mouse for this long
    "remote_min_interval_s": 120.0,  # at most one attempt in this time
    "remote_max_failures": 3,        # this many failed attempts in a row ...
    "remote_backoff_s": 1800.0,      # ... and the helper stops trying for this long
    "remote_permission_wait_s": 600.0,   # after macOS said no, look again at most this often
    "remote_script_timeout_s": 25.0,     # hard limit for one run of the switching script
    "remote_native": True,           # walk Playback's window through the accessibility API (false: always the System Events script)
    "remote_hamburger_names": ["Settings", "Menu", "Main Menu", "Hamburger", "Open Menu"],   # names of the top-right menu button; tried in order
    "remote_close_names": ["Close", "Close Menu", "Dismiss"],                     # names of the control that closes the menu
    "remote_point_recipe": {"screen": [1512, 982], "hamburger": [1463, 96], "close": [1248, 83]},   # fallback clicks; null = never click a point
    "lyrics_bus": True,              # POST /lyrics-bus may set a song's Lyrics Bus template on Playback's screen (false: never)
    "lyrics_bus_idle_s": 60.0,       # ... only when nobody has touched the keyboard or mouse for this long
    "osascript": "/usr/bin/osascript",
    "open": "/usr/bin/open",         # opens the Accessibility pane of System Settings when the macOS window cannot be shown
    "log_file": os.path.join(HOME, "Library", "Logs", "playback-library.log"),
}
CFG = dict(DEFAULTS)
CONFIG_PATH = DEFAULT_CONFIG_PATH
log = logging.getLogger("playback-library")
APP_DIR = os.path.dirname(os.path.abspath(__file__))     # where the installer put this file; an update replaces the files here
UPDATE_FILES = ("playback_library.py",)                   # the only file an update may carry

# ===== BEGIN helper-update core =====
# This block is the same, byte for byte, in the Playback helper (playback_library.py) and the Lightkey helper
# (lightkey_api.py); StagePilot's tests keep the two copies equal. It holds everything a signed self-update needs:
# the pinned public key, a pure-Python Ed25519 verifier (macOS command-line Python 3.9 has no Ed25519), the checks
# an update must pass, and the staged, journaled swap of the files. It makes no network connection.
UPDATE_PUBLIC_KEY = "Evky97ydM5zWJ02p6Wc7RguEHMglX3WRxiPrege4Op8="    # StagePilot's helper-signing key: raw 32 bytes, base64
UPDATE_MAX_BYTES = 2 * 1024 * 1024         # the largest request body /update reads
UPDATER_LEVEL = 1                          # what /health reports as "updater": this helper can update itself, protocol 1
_VERSION_LINE = re.compile(rb'^__version__ = "([0-9]+\.[0-9]+\.[0-9]+)"[ \t]*\r?$', re.M)
_SUMS_LINE = re.compile(r"^([0-9a-f]{64}) [ *]([A-Za-z0-9_][A-Za-z0-9_.-]*)$")


class UpdateRejected(Exception):
    """An update that must not be installed. `message` is one plain sentence; `status` the HTTP code to answer."""

    def __init__(self, message, status=422):
        Exception.__init__(self, message)
        self.message, self.status = message, status


# ---- Ed25519 signature check (RFC 8032, section 5.1.7), the plain reference algorithm. One check per update, so speed
# does not matter; clarity does. Points are kept as extended coordinates (X, Y, Z, T) with x = X/Z, y = Y/Z, T = X*Y/Z.
_ED_P = 2 ** 255 - 19                                           # the field: numbers modulo this prime
_ED_L = 2 ** 252 + 27742317777372353535851937790883648493       # the order of the base point
_ED_D = -121665 * pow(121666, _ED_P - 2, _ED_P) % _ED_P         # the curve constant d = -121665/121666
_ED_SQRT_M1 = pow(2, (_ED_P - 1) // 4, _ED_P)                   # a square root of -1


def _ed_x_from_y(y, sign):
    """The x of the curve point with this y and this low bit of x, or None when there is no such point."""
    if y >= _ED_P:
        return None
    x2 = (y * y - 1) * pow(_ED_D * y * y + 1, _ED_P - 2, _ED_P) % _ED_P
    if x2 == 0:
        return None if sign else 0
    x = pow(x2, (_ED_P + 3) // 8, _ED_P)
    if (x * x - x2) % _ED_P:
        x = x * _ED_SQRT_M1 % _ED_P
    if (x * x - x2) % _ED_P:
        return None
    return x if x & 1 == sign else _ED_P - x


def _ed_decode(data):
    """A 32-byte point encoding (y, with the low bit of x in the top bit) as a point, or None when it is not a valid point."""
    if len(data) != 32:
        return None
    y = int.from_bytes(data, "little")
    sign, y = y >> 255, y & ((1 << 255) - 1)
    x = _ed_x_from_y(y, sign)
    return None if x is None else (x, y, 1, x * y % _ED_P)


def _ed_add(a, b):
    """Point addition (the complete formula of RFC 8032, section 5.1.4)."""
    p = _ED_P
    e = (a[1] - a[0]) * (b[1] - b[0]) % p
    f = (a[1] + a[0]) * (b[1] + b[0]) % p
    g = 2 * a[3] * b[3] * _ED_D % p
    h = 2 * a[2] * b[2] % p
    e, f, g, h = f - e, h - g, h + g, f + e
    return (e * f % p, g * h % p, f * g % p, e * h % p)


def _ed_mul(n, point):
    """n * point by double-and-add."""
    result = (0, 1, 1, 0)                                      # the neutral point
    while n:
        if n & 1:
            result = _ed_add(result, point)
        point = _ed_add(point, point)
        n >>= 1
    return result


def _ed_same(a, b):
    """The two points are equal (compared without dividing: x1/z1 = x2/z2 and y1/z1 = y2/z2)."""
    return (a[0] * b[2] - b[0] * a[2]) % _ED_P == 0 and (a[1] * b[2] - b[1] * a[2]) % _ED_P == 0


def _ed_is_small_order(point):
    """The point is one of the 8 points of order dividing 8 (eight times it is the neutral point)."""
    x, y, z, _t = _ed_mul(8, point)
    return x % _ED_P == 0 and (y - z) % _ED_P == 0


_ED_BASE_Y = 4 * pow(5, _ED_P - 2, _ED_P) % _ED_P
_ED_BASE = (_ed_x_from_y(_ED_BASE_Y, 0), _ED_BASE_Y, 1, _ed_x_from_y(_ED_BASE_Y, 0) * _ED_BASE_Y % _ED_P)


def ed25519_verify(public_key, message, signature):
    """True only when `signature` (64 bytes) is a valid Ed25519 signature of `message` under `public_key` (32 bytes).
    Anything malformed (a wrong length, a point that is not on the curve, a non-canonical S) is simply False."""
    try:
        if len(public_key) != 32 or len(signature) != 64:
            return False
        a = _ed_decode(bytes(public_key))
        r = _ed_decode(bytes(signature[:32]))
        s = int.from_bytes(signature[32:], "little")
        if a is None or r is None or s >= _ED_L:               # S must be below the group order (no second encoding of a signature)
            return False
        if _ed_is_small_order(a) or _ed_is_small_order(r):    # no honest key or signature has one; with one the check proves nothing
            return False
        k = int.from_bytes(hashlib.sha512(bytes(signature[:32]) + bytes(public_key) + bytes(message)).digest(), "little") % _ED_L
        return _ed_same(_ed_mul(s, _ED_BASE), _ed_add(r, _ed_mul(k, a)))     # S*B == R + k*A
    except Exception:
        return False


# ---- what an update must pass
def parse_version(text):
    """'1.2.3' as (1, 2, 3); None for anything else."""
    m = re.fullmatch(r"([0-9]+)\.([0-9]+)\.([0-9]+)", text.strip()) if isinstance(text, str) else None
    return tuple(int(g) for g in m.groups()) if m else None


def parse_sums(text):
    """SHA256SUMS text as {file name: hex digest}. Every non-empty line must be '<64 hex>  <plain file name>', no name twice."""
    table = {}
    for line in text.split("\n"):
        if not line.strip():
            continue
        m = _SUMS_LINE.match(line.rstrip("\r"))
        if not m or m.group(2) in table:
            raise UpdateRejected("The update's checksum list is not valid.")
        table[m.group(2)] = m.group(1)
    return table


def check_update(request, expected, version_file, current):
    """Run the checks on a decoded /update body, in this order, and return (the new version text, {name: bytes}):
    the signature of SHA256SUMS against the pinned key; every file's SHA-256 against SHA256SUMS; the file names are
    exactly `expected`; the new version (read from `version_file`) is above `current`. Raises UpdateRejected."""
    files, sums, sig = request.get("files"), request.get("sums"), request.get("sig")
    if not isinstance(files, dict) or not isinstance(sums, str) or not isinstance(sig, str) or not all(isinstance(v, str) for v in files.values()):
        raise UpdateRejected("The update request is not in the expected shape.", 400)
    try:
        sig_bytes = base64.b64decode(sig, validate=True)
        signed = sums.encode("utf-8")
    except ValueError:                                         # not base64, or text that cannot be bytes (UnicodeEncodeError is a ValueError)
        sig_bytes, signed = b"", b""
    if not ed25519_verify(base64.b64decode(UPDATE_PUBLIC_KEY), signed, sig_bytes):
        raise UpdateRejected("The update is not signed by the StagePilot project.")
    table = parse_sums(sums)
    data = {}
    for name, encoded in files.items():
        try:
            data[name] = base64.b64decode(encoded, validate=True)
        except ValueError:
            raise UpdateRejected("A file in the update is not valid base64.", 400)
        if table.get(name) != hashlib.sha256(data[name]).hexdigest():
            raise UpdateRejected("A file in the update does not match the signed checksums.")
    if set(data) != set(expected):
        raise UpdateRejected("The update does not hold exactly the files this helper takes.")
    found = _VERSION_LINE.search(data[version_file])
    new, old = parse_version(found.group(1).decode()) if found else None, parse_version(current)
    if new is None or old is None:
        raise UpdateRejected("The update does not say which version it is.")
    if new <= old:
        raise UpdateRejected("The update is not newer than the version that runs (%s)." % current, 409)
    return found.group(1).decode(), data


def read_marker(app_dir, name):
    """The JSON object in app_dir/name, or None."""
    try:
        with open(os.path.join(app_dir, name), encoding="utf-8") as f:
            value = json.load(f)
        return value if isinstance(value, dict) else None
    except (OSError, ValueError):
        return None


def write_marker(app_dir, name, value):
    """Writes app_dir/name as JSON, all at once (a half-written marker is never seen)."""
    path = os.path.join(app_dir, name)
    with open(path + ".tmp", "w", encoding="utf-8") as f:
        json.dump(value, f)
        f.flush()
        os.fsync(f.fileno())
    os.replace(path + ".tmp", path)


def last_update_error(app_dir):
    """The sentence the wrapper left when a new version would not start and the old one was put back; None otherwise."""
    marker = read_marker(app_dir, "update-failed")
    message = marker.get("message") if marker else None
    return message if isinstance(message, str) and message else None


def stage_update(app_dir, data):
    """Writes the new files into app_dir/update/ (replacing any leftovers), checks that every .py compiles there, and
    records the plan in update/journal.json, last. Raises UpdateRejected when a file does not compile; nothing outside
    update/ is touched."""
    import py_compile
    stage = os.path.join(app_dir, "update")
    shutil.rmtree(stage, ignore_errors=True)
    os.makedirs(os.path.join(stage, "compiled"))
    try:
        for name, blob in sorted(data.items()):
            with open(os.path.join(stage, name), "wb") as f:
                f.write(blob)
                f.flush()
                os.fsync(f.fileno())
            if name.endswith(".py"):
                try:
                    py_compile.compile(os.path.join(stage, name), cfile=os.path.join(stage, "compiled", name + "c"), doraise=True)
                except py_compile.PyCompileError:
                    raise UpdateRejected("A file in the update does not compile.")
        shutil.rmtree(os.path.join(stage, "compiled"), ignore_errors=True)
        return stage
    except BaseException:
        shutil.rmtree(stage, ignore_errors=True)
        raise


def commit_update(app_dir, journal):
    """The swap. For each file in the journal, in order: keep the file that runs now as NAME.prev, then put the staged file
    in its place (an atomic rename). Safe to run again after a crash at any point: a file whose staged copy is gone was done
    before, so the same run finishes the rest. Last it marks the update as unproven (update-pending: the wrapper may put
    the .prev files back while the new version has not yet run for a while) and removes the journal and the staging folder."""
    stage = os.path.join(app_dir, "update")
    for name in journal["files"]:
        staged, final = os.path.join(stage, name), os.path.join(app_dir, name)
        if not os.path.exists(staged):
            continue
        if os.path.exists(final):
            shutil.copyfile(final, final + ".prev.tmp")
            os.replace(final + ".prev.tmp", final + ".prev")
        os.replace(staged, final)
    write_marker(app_dir, "update-pending", {"from": journal["from"], "to": journal["to"]})
    try:
        os.remove(os.path.join(app_dir, "update-failed"))
    except OSError:
        pass
    os.remove(os.path.join(stage, "journal.json"))
    shutil.rmtree(stage, ignore_errors=True)


def apply_update(app_dir, data, old_version, new_version):
    """Stage the files, write the journal, swap. After this returns the new set is in place; the caller replies and exits so
    that the service manager starts the new version."""
    stage = stage_update(app_dir, data)
    journal = {"from": old_version, "to": new_version, "files": sorted(data)}
    write_marker(stage, "journal.json", journal)
    commit_update(app_dir, journal)


def finish_interrupted_update(app_dir):
    """A crash between the first and the last rename left a journal: finish the swap. True when there was one."""
    journal = read_marker(os.path.join(app_dir, "update"), "journal.json")
    if not journal or not isinstance(journal.get("files"), list) or not isinstance(journal.get("from"), str) or not isinstance(journal.get("to"), str):
        return False
    if not all(isinstance(n, str) and re.fullmatch(r"[A-Za-z0-9_]+\.py", n) for n in journal["files"]):
        return False                                           # only plain .py names in the install folder, whatever the file says
    commit_update(app_dir, journal)
    return True


_PRIVATE_NETWORKS = None


def peer_is_private(address):
    """True for a loopback, private (10/8, 172.16/12, 192.168/16, fc00::/7) or link-local (169.254/16, fe80::/10) address:
    the local network only. An IPv4 address written as IPv6 counts as the IPv4 address."""
    import ipaddress
    global _PRIVATE_NETWORKS
    if _PRIVATE_NETWORKS is None:
        _PRIVATE_NETWORKS = [ipaddress.ip_network(n) for n in ("127.0.0.0/8", "10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16",
                                                              "169.254.0.0/16", "::1/128", "fc00::/7", "fe80::/10")]
    try:
        ip = ipaddress.ip_address(address.split("%")[0])
    except ValueError:
        return False
    if ip.version == 6 and ip.ipv4_mapped:
        ip = ip.ipv4_mapped
    return any(ip.version == net.version and ip in net for net in _PRIVATE_NETWORKS)
# ===== END helper-update core =====


# ===== BEGIN helper-resources core =====
# This block is the same, byte for byte, in the Playback helper (playback_library.py), the ProPresenter helper
# (propresenter_link.py) and the Lightkey helper (lightkey_api.py); StagePilot's tests keep the three copies equal.
# It keeps the helper from running out of open files (the rig's Library Link held 242 idle connections and then failed
# every request with "Too many open files"): more room at start, a cap on open connections that closes the oldest idle
# ones first, a watchdog that cleans at 60 % of the limit and restarts the helper (exit 0, the service manager starts it
# again) at 85 %, and the restart that StagePilot can ask for (POST /restart). Counts and words only: it never reports a
# path, a key or an address.
import errno
import socket
try:
    import resource
except ImportError:                                 # not macOS or Linux: there is no limit to raise and none to watch
    resource = None

FILE_LIMIT_STEPS = (10240, 4096, 2048)     # the open-file limit asked for at start; macOS refuses the larger ones on some systems
MAX_CONNECTIONS = 200                      # above this many open connections the oldest idle ones are closed
CLEAN_AT = 0.60                            # the watchdog closes idle connections (older than CLEAN_MIN_AGE_S) above this share of the limit
CLEAN_MIN_AGE_S = 10.0
RESTART_AT = 0.85                          # ... and restarts the helper if it is still above this share afterwards
WATCHDOG_EVERY_S = 30.0
RESTART_GRACE_S = 5.0                      # in-flight requests get this long before the process exits
RESTART_MAX_PER_HOUR = 3                   # self-restarts by the watchdog; beyond this the helper stays up and says so
RESTART_GAP_S = 30.0                       # POST /restart answers 429 when a restart was accepted this recently
RESTART_LEVEL = 1                          # what /health reports as "restart": this helper answers POST /restart, protocol 1
RESTART_STATE_NAME = "restart-state.json"  # next to config.json: why the last restart happened


def _unlimited(res, value):
    return value is None or value < 0 or value == getattr(res, "RLIM_INFINITY", -1)


def raise_file_limit(res=None):
    """Raise the soft open-file limit to min(hard limit, 10240); when the system refuses, step down 4096, then 2048 and keep what
    worked. Returns (old, new), or None when the limit cannot be read. Never raises: a helper always starts."""
    res = res if res is not None else resource
    if res is None:
        return None
    try:
        soft, hard = res.getrlimit(res.RLIMIT_NOFILE)
    except (AttributeError, ValueError, OSError):
        return None
    new = soft
    for step in FILE_LIMIT_STEPS:
        want = step if _unlimited(res, hard) else min(step, hard)
        if _unlimited(res, soft) or want <= soft:   # there is already as much room as this step would give
            break
        try:
            res.setrlimit(res.RLIMIT_NOFILE, (want, hard))
        except (ValueError, OSError):
            continue
        new = want
        break
    return soft, new


def file_limit(res=None):
    """The soft limit on open files, or None when it is unknown or unlimited."""
    res = res if res is not None else resource
    if res is None:
        return None
    try:
        soft = res.getrlimit(res.RLIMIT_NOFILE)[0]
    except (AttributeError, ValueError, OSError):
        return None
    return None if _unlimited(res, soft) else soft


def count_open_files():
    """How many files this process has open now (or None): the entries of /dev/fd, which macOS and Linux both have."""
    for folder in ("/dev/fd", "/proc/self/fd"):
        try:
            return max(0, len(os.listdir(folder)) - 1)      # the listing itself holds one descriptor
        except OSError:
            continue
    return None


class ConnectionGuard(object):
    """The open connections of one server: each is idle (nothing being handled) or busy (a request is being handled). Closing is
    done with shutdown(), which wakes the thread that waits on the socket; that thread then closes the file itself."""

    def __init__(self, clock=time.monotonic):
        self.clock = clock
        self.lock = threading.Lock()
        self.items = {}                          # socket -> [opened, idle since, busy, closing]

    def opened(self, sock):
        now = self.clock()
        with self.lock:
            self.items[sock] = [now, now, False, False]

    def closed(self, sock):
        with self.lock:
            self.items.pop(sock, None)

    def set_busy(self, sock, busy):
        with self.lock:
            item = self.items.get(sock)
            if item is not None:
                item[2] = bool(busy)
                if not busy:
                    item[1] = self.clock()

    def count(self):
        with self.lock:
            return len(self.items)

    def busy_count(self):
        with self.lock:
            return sum(1 for item in self.items.values() if item[2])

    def _close(self, sock, item):
        item[3] = True
        try:
            sock.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass

    def close_idle(self, min_age=0.0, keep=None):
        """Close every idle connection that has been idle for at least min_age seconds, oldest first. Never a busy one.
        Returns how many."""
        now = self.clock()
        with self.lock:
            found = sorted((item[1], id(sock), sock, item) for sock, item in self.items.items()
                           if not item[2] and not item[3] and sock is not keep and now - item[1] >= min_age)
            for _, _, sock, item in found:
                self._close(sock, item)
            return len(found)

    def trim(self, cap, keep=None):
        """Above `cap` connections, close the oldest idle ones until the count is back under it. Never a busy one, never `keep`
        (the connection that was just accepted). Returns how many."""
        with self.lock:
            live = sum(1 for item in self.items.values() if not item[3])
            if live <= cap:
                return 0
            found = sorted((item[1], id(sock), sock, item) for sock, item in self.items.items()
                           if not item[2] and not item[3] and sock is not keep)
            closed = 0
            for _, _, sock, item in found:
                if live - closed <= cap:
                    break
                self._close(sock, item)
                closed += 1
            return closed


class GuardedServerMixin(object):
    """Put in front of ThreadingHTTPServer: counts the open connections, keeps them under the cap, and gives way when the
    process is out of files."""
    max_connections = MAX_CONNECTIONS
    request_queue_size = 128                 # clients waiting to be accepted cost the kernel a queue entry, not an open file here
    guard = None
    _emfile_logged = 0.0

    def __init__(self, *args, **kwargs):
        self.guard = ConnectionGuard()
        super(GuardedServerMixin, self).__init__(*args, **kwargs)

    def connection_cap(self):
        cap = self.max_connections
        limit = file_limit()
        if limit:                                    # a small limit leaves room for the files the helper itself needs
            cap = min(cap, max(4, int(limit * 0.5)))
        return cap

    def process_request(self, request, client_address):
        self.guard.opened(request)
        try:
            self.guard.trim(self.connection_cap(), keep=request)
        except Exception:
            log.exception("connection cap")
        super(GuardedServerMixin, self).process_request(request, client_address)

    def close_request(self, request):
        self.guard.closed(request)
        super(GuardedServerMixin, self).close_request(request)

    def get_request(self):
        try:
            return super(GuardedServerMixin, self).get_request()
        except OSError as e:
            if e.errno in (errno.EMFILE, errno.ENFILE):
                # Out of files: every idle connection gives way to the one that is waiting to be accepted.
                closed = self.guard.close_idle()
                now = time.monotonic()
                if now - self._emfile_logged > 10.0:
                    self._emfile_logged = now
                    log.warning("out of open files: closed %d idle connection(s)", closed)
                time.sleep(0.05)
            raise

    def drain(self, timeout=RESTART_GRACE_S):
        """After serve_forever returned: wait up to `timeout` seconds for the requests being handled to finish."""
        end = time.monotonic() + timeout
        while self.guard.busy_count() and time.monotonic() < end:
            time.sleep(0.05)


class TrackedHandlerMixin(object):
    """Put in front of BaseHTTPRequestHandler: the connection is busy from the moment a request line has arrived until the
    request has been answered, idle while it waits for the next one."""

    def parse_request(self):
        ok = super(TrackedHandlerMixin, self).parse_request()
        guard = getattr(self.server, "guard", None)
        if guard is not None:
            guard.set_busy(self.request, True)
        return ok

    def handle_one_request(self):
        try:
            super(TrackedHandlerMixin, self).handle_one_request()
        finally:
            guard = getattr(self.server, "guard", None)
            if guard is not None:
                guard.set_busy(self.request, False)


def _plain(text, limit=120):
    return "".join(ch for ch in str(text) if " " <= ch <= "~")[:limit]


def _iso(epoch):
    return time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(epoch))


class Resources(object):
    """What the helper knows about its own open files and restarts: the state file, the restart itself, the guard against a
    restart loop, and the answer /health gives."""

    def __init__(self, clock=time.time, monotonic=time.monotonic):
        self.clock, self.monotonic = clock, monotonic
        self.started = monotonic()
        self.lock = threading.RLock()
        self.path = None
        self.last = None                        # {"at": epoch, "reason": text} of the most recent restart
        self.recent = []                        # [{"at", "reason", "auto"}] of the last 24 hours
        self.accepted_at = None                 # when a restart was last accepted by this process (monotonic)
        self.held = False                       # the watchdog wants a restart but the hourly guard says no
        self.stopping = False
        self.server = None
        self.exit = os._exit                    # the last resort when the process does not end by itself

    def configure(self, config_path):
        """Keep the state next to the config file, and read back what an earlier run wrote."""
        self.path = os.path.join(os.path.dirname(os.path.abspath(config_path)), RESTART_STATE_NAME)
        self.load()

    def load(self):
        self.last, self.recent = None, []
        try:
            with open(self.path, "r") as f:
                data = json.load(f)
        except (OSError, ValueError, TypeError):
            return
        if not isinstance(data, dict):
            return

        def entry(value):
            if isinstance(value, dict) and isinstance(value.get("at"), (int, float)) and not isinstance(value.get("at"), bool):
                return {"at": float(value["at"]), "reason": _plain(value.get("reason", "")), "auto": value.get("auto") is True}
            return None
        self.last = entry(data.get("last"))
        self.recent = [e for e in (entry(v) for v in (data.get("recent") if isinstance(data.get("recent"), list) else [])[-20:]) if e]

    def _save(self):
        if not self.path:
            return
        data = json.dumps({"last": self.last, "recent": self.recent}).encode("utf-8")
        tmp = self.path + ".tmp"
        try:
            fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
            with os.fdopen(fd, "wb") as f:
                f.write(data)
                f.flush()
                os.fsync(f.fileno())
            os.chmod(tmp, 0o600)
            os.replace(tmp, self.path)
        except OSError:
            log.exception("restart state could not be written")

    def restarts_24h(self):
        now = self.clock()
        return sum(1 for e in self.recent if e["auto"] and now - e["at"] < 86400)

    def auto_allowed(self):
        """False once the watchdog has restarted the helper RESTART_MAX_PER_HOUR times in the last hour."""
        now = self.clock()
        return sum(1 for e in self.recent if e["auto"] and now - e["at"] < 3600) < RESTART_MAX_PER_HOUR

    def gap_left(self):
        """Seconds until a restart may be accepted again (0 when one may be accepted now)."""
        left = 0.0
        if self.accepted_at is not None:
            left = RESTART_GAP_S - (self.monotonic() - self.accepted_at)
        if self.last is not None:                # a restart of the process before this one counts too
            left = max(left, RESTART_GAP_S - (self.clock() - self.last["at"]))
        return max(0.0, left)

    def restart(self, reason, auto, delay=0.0):
        """Write down why, then stop serving after `delay` seconds: serve_forever returns, in-flight requests get RESTART_GRACE_S,
        the process exits 0 and the service manager (launchd KeepAlive) starts it again."""
        reason = _plain(reason)
        with self.lock:
            now = self.clock()
            self.stopping = True
            self.accepted_at = self.monotonic()
            self.last = {"at": now, "reason": reason, "auto": bool(auto)}
            self.recent = [e for e in self.recent if now - e["at"] < 86400][-19:] + [dict(self.last)]
            self._save()
        log.warning("restarting (%s)", reason)
        timer = threading.Timer(delay, self._stop)
        timer.daemon = True
        timer.start()

    def _stop(self):
        guard = threading.Timer(RESTART_GRACE_S + 5.0, lambda: self.exit(0))     # if the process does not end by itself
        guard.daemon = True
        guard.start()
        if self.server is not None:
            self.server.shutdown()

    def manual_restart(self, busy):
        """POST /restart, after the caller was checked. `busy` is None or the words for what must not be cut in the middle.
        Returns (status, answer, headers)."""
        with self.lock:
            left = self.gap_left()
            if left > 0:
                wait = int(left) + 1
                return 429, {"error": "too_soon", "message": "A restart was accepted a moment ago.", "retry_after_s": wait}, {"Retry-After": str(wait)}
            if busy:
                return 409, {"error": "busy", "message": busy}, {}
            self.restart("restart requested", False, delay=0.5)
        return 202, {"restarting": True}, {"Connection": "close"}

    def health(self, count_files=count_open_files, limit=file_limit):
        """The part of the signed /health answer about open files and restarts. Counts and words, nothing else."""
        guard = getattr(self.server, "guard", None)
        last = None
        if self.last is not None:
            last = {"at": _iso(self.last["at"]), "reason": self.last["reason"]}
        resources = {"open_files": count_files(), "file_limit": limit(), "connections": guard.count() if guard is not None else 0,
                     "uptime_s": int(self.monotonic() - self.started), "restarts_24h": self.restarts_24h(), "last_restart": last}
        if self.held:
            resources["restart_held"] = True
        return {"restart": RESTART_LEVEL, "resources": resources}


class Watchdog(threading.Thread):
    """Every WATCHDOG_EVERY_S seconds: above 60 % of the open-file limit close the idle connections older than 10 s; if the count is
    still above 85 % afterwards, restart (at most RESTART_MAX_PER_HOUR times an hour)."""

    def __init__(self, resources, count_files=count_open_files, limit=file_limit, every=None, settle=0.5, sleep=time.sleep):
        threading.Thread.__init__(self, name="open-files-watchdog")
        self.daemon = True
        self.res, self.count_files, self.limit, self.settle, self.sleep = resources, count_files, limit, settle, sleep
        self.every = WATCHDOG_EVERY_S if every is None else every
        self.halt = threading.Event()

    def run(self):
        while not self.halt.wait(self.every):
            try:
                self.tick()
            except Exception:
                log.exception("open-files watchdog")

    def tick(self):
        """One look. Returns what it did: unknown, ok, cleaned, restart, held or stopping."""
        res = self.res
        if res.stopping:
            return "stopping"
        n, limit = self.count_files(), self.limit()
        if n is None or not limit:
            return "unknown"
        if n <= CLEAN_AT * limit:
            res.held = False
            return "ok"
        guard = getattr(res.server, "guard", None)
        closed = guard.close_idle(CLEAN_MIN_AGE_S) if guard is not None else 0
        if closed:
            log.warning("open files %d/%d: closed %d idle connection(s)", n, limit, closed)
            self.sleep(self.settle)                  # the closed connections give their files back as their threads wake
            again = self.count_files()
            n = again if again is not None else n
        if n <= RESTART_AT * limit:
            res.held = False
            return "cleaned"
        if not res.auto_allowed():
            if not res.held:
                log.error("open files %d/%d but the helper already restarted %d times this hour: staying up", n, limit, RESTART_MAX_PER_HOUR)
            res.held = True
            return "held"
        res.held = False
        res.restart("open files %d/%d" % (n, limit), True)
        return "restart"


RES = Resources()


def start_resources(server, config_path):
    """At start, once the server exists: read back why the last run restarted, and start the watchdog."""
    RES.configure(config_path)
    RES.server = server
    Watchdog(RES).start()
# ===== END helper-resources core =====


# ---- key authentication (docs/api.md, "Key")
MIN_KEY_LENGTH = 32
TIME_WINDOW_S = 120          # a signature is good while |now - X-PBL-Time| <= this
FAIL_LIMIT = 10              # this many bad signatures from one address ...
FAIL_WINDOW_S = 60           # ... within this many seconds ...
BLOCK_S = 60                 # ... and that address gets 429 for this long
FAIL_TABLE_MAX = 512         # addresses remembered at once
LOG_ADDR_EVERY_S = 30        # one "rejected request" log line per address per this many seconds
LOG_GLOBAL_MAX = 20          # ... and at most this many lines per FAIL_WINDOW_S in total


def _now():
    return time.time()       # tests replace this to move the clock

SCALE_NAMES = ("quarters", "eighths", "sixteenths", "accents")


# ---------------------------------------------------------------- small helpers
def core_time(x):
    """Core Data seconds -> Unix seconds (None stays None)."""
    return None if x is None else float(x) + CORE_DATA_EPOCH


def iso_utc(unix):
    return None if unix is None else time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(unix))


def local_date(unix):
    return None if unix is None else time.strftime("%Y-%m-%d", time.localtime(unix))


def r3(x):
    return None if x is None else round(float(x), 3)


def norm(row):
    """sqlite3.Row -> dict with Playback's Z prefix removed and lower-case names (ZSETLISTSONGID -> setlistsongid)."""
    out = {}
    for k in row.keys():
        out[k[1:].lower() if k.startswith("Z") and not k.startswith("Z_") else k.lower()] = row[k]
    return out


def json_blob(x, default=None):
    """Parsed JSON from a text or blob column (None or garbage gives the default)."""
    try:
        if isinstance(x, (bytes, bytearray)):
            x = bytes(x).decode("utf-8", "replace")
        return json.loads(x) if x else default
    except ValueError:
        return default


def text(x, n=200):
    return x[:n] if isinstance(x, str) else x


MAX_ARTWORK_BYTES = 2_000_000       # the real covers are 7 to 77 KB; anything near this is not a cover


def image_type(data):
    """'image/jpeg' or 'image/png' when the bytes start like one, else None (never serve anything else)."""
    if not isinstance(data, (bytes, bytearray)) or not 8 < len(data) <= MAX_ARTWORK_BYTES:
        return None
    if data[:3] == b"\xff\xd8\xff":
        return "image/jpeg"
    if data[:8] == b"\x89PNG\r\n\x1a\n":
        return "image/png"
    return None


class Blob:
    """A binary answer (a song's cover picture): bytes, content type and a tag that changes when the bytes do."""

    def __init__(self, content_type, data):
        self.content_type, self.data = content_type, bytes(data)
        self.etag = '"%s"' % hashlib.sha1(self.data).hexdigest()[:16]


def interface_addrs():
    """{interface: ipv4} for every interface that has an address (parsed from ifconfig)."""
    out = {}
    try:
        txt = subprocess.run(["/sbin/ifconfig", "-a"], capture_output=True, text=True, timeout=5).stdout
    except Exception:
        return out
    cur = None
    for line in txt.splitlines():
        m = re.match(r"^([a-z0-9]+):", line)
        if m:
            cur = m.group(1)
            continue
        m = re.match(r"^\s+inet (\d+\.\d+\.\d+\.\d+)", line)
        if m and cur:
            out.setdefault(cur, m.group(1))
    return out


# ---------------------------------------------------------------- arrangement -> performed timeline
def performed_segments(sections):
    """Turn the arrangement's ordered sections into the timeline that Playback plays.

    Each section plays original-audio seconds [orig_start + trim_start, orig_end - trim_end). The pieces are laid
    end to end from 0 (the arranged song's own clock). Playback's clock ends where the sections end: measured on
    the real Playback, one song whose stored end time was 24.7 s earlier still ran to the end of its sections.
    Loop counts are NOT applied (their meaning is not verified); sections that carry one are flagged in the output.
    """
    segs, t = [], 0.0
    for i, s in enumerate(sections):
        a = (s.get("orig_start") or 0.0) + (s.get("trim_start") or 0.0)
        b = (s.get("orig_end") or 0.0) - (s.get("trim_end") or 0.0)
        if b <= a:
            continue
        segs.append({"index": i, "start": a, "end": b, "perf_start": t, "perf_end": t + (b - a)})
        t += b - a
    return segs, t


def to_performed(segs, t_original):
    """Every performed time at which original-audio second t_original is played (a repeated section gives several)."""
    return [g["perf_start"] + (t_original - g["start"]) for g in segs if g["start"] <= t_original < g["end"]]


def effective_performed(segs, t_original):
    """When a value that holds from original second t_original starts to count in the played song. A value set inside
    a trimmed-away part (a tempo set at 0 s under a trimmed count-off) counts from the next second that is played."""
    p = to_performed(segs, t_original)
    if p:
        return p[0]
    later = [g for g in segs if g["start"] >= t_original]
    return later[0]["perf_start"] if later else None


# ---------------------------------------------------------------- NSKeyedArchiver float lists (the beat grid)
def keyed_floats(blob):
    """Seconds stored by Playback as an archived NSArray of numbers. Falls back to every number in the archive."""
    if not isinstance(blob, (bytes, bytearray)) or not blob:
        return []
    try:
        arc = plistlib.loads(bytes(blob))
        objs = arc["$objects"]
    except Exception:
        return []
    vals = None
    for o in objs:
        if isinstance(o, dict) and "NS.objects" in o:
            vals = []
            for u in o["NS.objects"]:
                v = objs[u.data] if isinstance(u, plistlib.UID) else u
                if isinstance(v, (int, float)) and not isinstance(v, bool):
                    vals.append(float(v))
            if vals:
                break
    if not vals:
        vals = [float(o) for o in objs if isinstance(o, float)]
    return sorted(vals)


# ---------------------------------------------------------------- waveform pictures (PNG, standard library only)
_NZ = bytes([0] + [1] * 255)


def _add_mod256(x, y):
    n = len(x)
    a, b = int.from_bytes(x, "little"), int.from_bytes(y, "little")
    m7, m8 = int.from_bytes(b"\x7f" * n, "little"), int.from_bytes(b"\x80" * n, "little")
    return (((a & m7) + (b & m7)) ^ ((a ^ b) & m8)).to_bytes(n, "little")


def png_ink_columns(path):
    """(width, height, per-column count of visible pixels). Reads only the alpha channel of an 8-bit RGBA or
    grey+alpha PNG: the PNG filters work on each channel on its own, so the picture is not decoded in colour."""
    with open(path, "rb") as f:
        data = f.read()
    if data[:8] != b"\x89PNG\r\n\x1a\n":
        raise ValueError("not a PNG")
    pos, idat, ihdr = 8, [], None
    while pos + 8 <= len(data):
        n, kind = struct.unpack(">I4s", data[pos:pos + 8])
        body = data[pos + 8:pos + 8 + n]
        pos += 12 + n
        if kind == b"IHDR":
            ihdr = struct.unpack(">IIBBBBB", body)
        elif kind == b"IDAT":
            idat.append(body)
        elif kind == b"IEND":
            break
    if ihdr is None:
        raise ValueError("PNG without a header")
    w, h, depth, ctype, _, _, interlace = ihdr
    if depth != 8 or interlace or ctype not in (4, 6):
        raise ValueError("unsupported PNG (need 8-bit RGBA or grey+alpha, not interlaced)")
    bpp = 4 if ctype == 6 else 2
    raw = zlib.decompress(b"".join(idat))
    stride = 1 + w * bpp
    if len(raw) < h * stride:
        raise ValueError("PNG data is short")
    if h > 255:
        raise ValueError("picture too tall (%d rows)" % h)
    prev = bytes(w)
    acc = 0
    for r in range(h):
        f = raw[r * stride]
        row = raw[r * stride + 1:(r + 1) * stride]
        a = row[bpp - 1::bpp]
        if f == 0:
            cur = a
        elif f == 1:
            cur = bytes(itertools.accumulate(a, lambda x, y: (x + y) & 255))
        elif f == 2:
            cur = _add_mod256(a, prev)
        elif f == 3:
            b = bytearray(a)
            left = 0
            for i in range(w):
                left = b[i] = (b[i] + ((left + prev[i]) >> 1)) & 255
            cur = bytes(b)
        elif f == 4:
            b = bytearray(a)
            left = ul = 0
            for i in range(w):
                up = prev[i]
                p = left + up - ul
                pa, pb, pc = abs(p - left), abs(p - up), abs(p - ul)
                pred = left if (pa <= pb and pa <= pc) else (up if pb <= pc else ul)
                left = b[i] = (b[i] + pred) & 255
                ul = up
            cur = bytes(b)
        else:
            raise ValueError("bad PNG filter %d" % f)
        prev = cur
        acc += int.from_bytes(cur.translate(_NZ), "little")     # one count per column; at most 255 rows, so no carry between columns
    return w, h, acc.to_bytes(w, "little")


def columns_per_second(name):
    """Waveform<scale>x.<n>.png holds n * scale^2 / 2 columns per second (checked on two songs: 1x.32 = 16, 2x.32 = 64)."""
    m = re.match(r"Waveform(\d)x\.(\d+)\.png$", name)
    return None if not m else int(m.group(2)) * int(m.group(1)) ** 2 / 2.0


def bucket(values, per_bucket):
    """(peaks, means) of a column list cut into buckets of per_bucket columns (a float)."""
    n = len(values)
    count = max(1, int(round(n / per_bucket)))
    peaks, means = [], []
    for i in range(count):
        lo, hi = int(i * n / count), max(int(i * n / count) + 1, int((i + 1) * n / count))
        part = values[lo:hi]
        if not part:
            break
        peaks.append(max(part))
        means.append(sum(part) / len(part))
    return peaks, means


# ---------------------------------------------------------------- the library
# What the arrangement's sections add up to (kept pieces only), the same sum as performed_segments(): the arranged song's length.
_KEPT_END = "(x.ZENDTIMEORIGINAL - coalesce(x.ZSTOREDENDTIMETRIMOFFSET, 0))"
_KEPT_START = "(x.ZSTARTTIMEORIGINAL + coalesce(x.ZSTOREDSTARTTIMETRIMOFFSET, 0))"
SECTIONS_TOTAL_SQL = ("(select sum(case when %s > %s then %s - %s else 0 end) from ZSONGSECTION x where x.ZARRANGEMENT = a.Z_PK)"
                      % (_KEPT_END, _KEPT_START, _KEPT_END, _KEPT_START))


class Library:
    """A throttled read-only copy of Playback's database, plus every question the API asks of it."""

    def __init__(self):
        self.lock = threading.RLock()
        self.src = None            # the original AppData.storedata
        self.copy = None           # our copy
        self.sig = None
        self.checked = 0.0
        self.changed_at = None
        self.error = None          # None | "missing" | "denied" | "unreadable"
        self.detail = ""
        self.names = {}            # section type id -> metadata row
        self.keys = {}
        self.track_types = {}
        self.handled = 0           # database generation the watch loop has indexed
        self.history_last = {}
        self.prefetch_done = set()
        self.generation = 0

    # -- paths
    def songs_dir(self):
        return os.path.join(CFG["container"], "Documents", "Songs")

    def find_source(self):
        base = os.path.join(CFG["container"], "Library")
        try:
            for root, _dirs, files in os.walk(base):
                if "AppData.storedata" in files:
                    return os.path.join(root, "AppData.storedata")
        except PermissionError:
            raise
        return None

    def data_path(self, *parts):
        return os.path.join(CFG["data_dir"], *parts)

    # -- refresh
    def refresh(self, force=False):
        """Copy the database again when Playback changed it. Returns True when the copy is new."""
        with self.lock:
            now = time.time()
            if not force and self.copy and now - self.checked < CFG["refresh_min_interval_s"]:
                return False
            self.checked = now
            try:
                if self.src is None or not os.path.exists(self.src):
                    self.src = self.find_source()
                if self.src is None:
                    self.error, self.detail = "missing", "Playback's database was not found under %s" % CFG["container"]
                    return False
                parts = [self.src, self.src + "-wal", self.src + "-shm"]
                sig = tuple((os.path.getmtime(p), os.path.getsize(p)) if os.path.exists(p) else None for p in parts)
                if sig == self.sig and self.copy and os.path.exists(self.copy):
                    self.error = None
                    return False
                dest = self.data_path("db")
                tmp = dest + ".new"
                shutil.rmtree(tmp, ignore_errors=True)
                os.makedirs(tmp)
                for p in parts:
                    if os.path.exists(p):
                        shutil.copy2(p, os.path.join(tmp, os.path.basename(p)))
                shutil.rmtree(dest, ignore_errors=True)
                os.rename(tmp, dest)
                self.copy = os.path.join(dest, "AppData.storedata")
                self._load_lookup()          # also proves that the copy opens (a copy made mid-write does not)
                self.sig, self.error, self.detail = sig, None, ""
                self.changed_at = now
                self.generation += 1
                return True
            except PermissionError as e:
                self.copy, self.sig = None, None
                self.error, self.detail = "denied", "macOS did not let the agent read Playback's data (%s)" % e
            except (OSError, sqlite3.Error) as e:
                self.copy, self.sig = None, None
                self.error, self.detail = "unreadable", str(e)
            return False

    def connect(self):
        db = sqlite3.connect("file:%s?mode=ro" % self.copy, uri=True, check_same_thread=False)
        db.row_factory = sqlite3.Row
        return db

    def query(self, sql, *args):
        self.refresh()
        if not self.copy:
            raise LookupError(self.detail or "the Playback library is not readable")
        with self.lock:
            db = self.connect()
            try:
                return [norm(r) for r in db.execute(sql, args).fetchall()]
            finally:
                db.close()

    def _load_lookup(self):
        db = self.connect()
        try:
            self.names = {}
            for r in db.execute("select * from ZMETADATASECTION"):
                n = norm(r)
                self.names[n["partid"]] = n
            self.keys = {}
            for r in db.execute("select * from ZMETADATAKEY"):
                n = norm(r)
                self.keys[n["id"]] = n
            self.track_types = {}
            for r in db.execute("select * from ZMETADATATRACK"):
                n = norm(r)
                self.track_types[n["partid"]] = n
        finally:
            db.close()

    # -- keys, sections
    def key_info(self, key_id):
        k = self.keys.get(key_id)
        if not k:
            return {"id": key_id, "name": None}
        return {"id": key_id, "name": k.get("title"), "scale": k.get("storedscale"), "accidental": k.get("storedaccidental")}

    def section_name(self, type_id):
        n = self.names.get(type_id)
        return n.get("title") if n else None

    # -- setlists
    def api_data(self, row):
        d = json_blob(row.get("sourceapisetlistdata"), {})
        return d if isinstance(d, dict) else {}

    def setlist_summary(self, r, count, api=None):
        perf, loaded = core_time(r.get("performancedate")), core_time(r.get("lastloadeddate"))
        api = api if api is not None else self.api_data(r)
        return {
            "setlist_id": r.get("setlistid"), "title": r.get("title"),
            "performance_utc": iso_utc(perf), "performance_date": local_date(perf),
            "loaded_utc": iso_utc(loaded), "service_type": r.get("servicetypetitle"), "service_type_id": r.get("servicetypeid"),
            "songs": count, "pinned": bool(r.get("pinned")), "planning_center_auto_update": bool(r.get("planningcenterautoupdate")),
            "foreign_id": api.get("foreignID") or None, "foreign_type_id": api.get("foreignTypeID") or None,       # 0 = not linked to Planning Center
            "times": [{"start": t.get("startTime"), "end": t.get("endTime")} for t in api.get("times", []) if isinstance(t, dict)],
            "notes": text(r.get("notes"), 500), "comment": text(api.get("comment"), 500),
        }

    def setlists(self, limit=30):
        counts = {r["setlist"]: r["n"] for r in self.query("select ZSETLIST as setlist, count(*) as n from ZSONG group by ZSETLIST")}
        rows = self.query("select * from ZSETLIST order by ZPERFORMANCEDATE desc, Z_PK desc limit ?", limit)
        return [self.setlist_summary(r, counts.get(r["z_pk"], 0)) for r in rows]

    def find_setlist(self, which):
        """which: a Playback setlist id, 'current' (most recently opened), 'latest' (newest performance date) or YYYY-MM-DD."""
        if which == "current":
            rows = self.query("select * from ZSETLIST order by ZLASTLOADEDDATE desc, Z_PK desc limit 1")
        elif which == "latest":
            rows = self.query("select * from ZSETLIST order by ZPERFORMANCEDATE desc, Z_PK desc limit 1")
        elif re.match(r"^\d{4}-\d\d-\d\d$", which):
            rows = [r for r in self.query("select * from ZSETLIST order by ZPERFORMANCEDATE desc") if local_date(core_time(r.get("performancedate"))) == which][:1]
        elif which.isdigit():
            rows = self.query("select * from ZSETLIST where ZSETLISTID = ? order by Z_PK desc limit 1", int(which))
        else:
            rows = []
        return rows[0] if rows else None

    def song_rows(self, where, *args):
        sql = ("select s.*, a.ZTITLE as arr_title, " + SECTIONS_TOTAL_SQL + " as arr_total "
               "from ZSONG s left join ZSONGARRANGEMENT a on a.ZID = s.ZWORKINGCOPYARRANGEMENTID and a.ZSONG = s.Z_PK "
               + where)
        return self.query(sql, *args)

    def song_summary(self, s, api_item=None):
        api_item = api_item or {}
        return {
            "setlist_song_id": s.get("setlistsongid"), "order": s.get("order"), "title": s.get("title"), "artist": s.get("artistname"),
            "album": api_item.get("album"), "key": self.key_info(s.get("keyid")), "key_original": self.key_info(s.get("keyidoriginal")),
            "bpm": r3(s.get("bpm")), "bpm_original": r3(s.get("bpmoriginal")),
            "length_s": r3(s.get("arr_total")), "arrangement": s.get("arr_title"),
            "planning_center_song_id": api_item.get("pcSongID") or None, "content_id": s.get("contentid"), "content_type_id": s.get("contenttypeid"),
            "lyric_cue_type_id": s.get("lyriccuetypeid"),         # the Lyrics Bus choice: -1 User Cues, 0 ProPresenter 1 Line Template
            "rental_expires_utc": iso_utc(core_time(s.get("rentalexpirationdate"))), "free_rental": bool(s.get("freerental")), "unowned": bool(s.get("unowned")),
            "content_status": s.get("storedcontentstatus"), "artwork": self.artwork_info(s),
        }

    def artwork_info(self, s):
        """Where this song's cover picture is served from, or None when Playback holds none (or something that is not a picture)."""
        data = s.get("artworkdata")
        kind = image_type(data)
        if kind is None or s.get("setlistsongid") is None:
            return None
        return {"path": "/songs/%s/artwork" % s["setlistsongid"], "type": kind, "bytes": len(data), "etag": Blob(kind, data).etag}

    def artwork(self, sid):
        """The cover picture of one song as a Blob; None when the song is unknown or holds no picture."""
        s = self.song_row(sid)
        kind = image_type(s.get("artworkdata")) if s else None
        return Blob(kind, s["artworkdata"]) if kind else None

    def setlist(self, which):
        r = self.find_setlist(which)
        if r is None:
            return None
        api = self.api_data(r)
        items = {i.get("setlistSongID"): i for i in api.get("items", []) if isinstance(i, dict)}
        songs = self.song_rows("where s.ZSETLIST = ? order by s.ZORDER", r["z_pk"])
        out = self.setlist_summary(r, len(songs), api)
        out["items"] = []
        for s in songs:
            item = self.song_summary(s, items.get(s.get("setlistsongid")))
            played = self.played(s)
            item["scan_length_s"] = self.scan_length(s, played[2], played[3]) if played else None
            out["items"].append(item)
        return out

    def library(self, q=None, limit=500):
        rows = self.song_rows("order by s.ZTITLE collate nocase")
        out, seen = [], set()
        for s in rows:
            key = (s.get("contenttypeid"), s.get("contentid"))
            if key in seen:
                continue
            seen.add(key)
            if q and q.lower() not in (s.get("title") or "").lower():
                continue
            out.append({"title": s.get("title"), "artist": s.get("artistname"), "content_id": s.get("contentid"),
                        "key": self.key_info(s.get("keyid"))["name"], "bpm": r3(s.get("bpm")),
                        "setlist_song_id": s.get("setlistsongid"), "length_s": r3(s.get("arr_total"))})
            if len(out) >= limit:
                break
        return out

    # -- one song
    def song_row(self, sid):
        rows = self.song_rows("left join ZSETLIST l on l.Z_PK = s.ZSETLIST where s.ZSETLISTSONGID = ? order by l.ZPERFORMANCEDATE desc, s.Z_PK desc", sid)
        return rows[0] if rows else None

    def arrangement(self, s):
        rows = self.query("select * from ZSONGARRANGEMENT where ZID = ? and ZSONG = ?", s.get("workingcopyarrangementid"), s["z_pk"])
        if not rows:
            rows = self.query("select * from ZSONGARRANGEMENT where ZID = ?", s.get("workingcopyarrangementid"))
        return rows[0] if rows else None

    def sections(self, arr):
        out = []
        for i, x in enumerate(self.query("select * from ZSONGSECTION where ZARRANGEMENT = ? order by Z_FOK_ARRANGEMENT", arr["z_pk"])):
            t = x.get("storedsectiontype")
            out.append({"order": i, "type_id": t, "name": self.section_name(t),
                        "edited_type_id": x.get("editedsectiontypeid"), "edited_name": self.section_name(x.get("editedsectiontypeid")),
                        "orig_start": x.get("starttimeoriginal"), "orig_end": x.get("endtimeoriginal"),
                        "trim_start": x.get("storedstarttimetrimoffset"), "trim_end": x.get("storedendtimetrimoffset"),
                        "loops": x.get("loopcount"), "loop_infinite": bool(x.get("loopinfinite")),
                        "playback_section_id": x.get("storedsetlistsongsectionid"), "content_section_id": x.get("contentsectionid"),
                        "original": bool(x.get("isoriginalsection")), "count_in": x.get("storedplaycountin"), "guide_cue": x.get("storedplayguidecue"),
                        "_pk": x["z_pk"]})
        return out

    def played(self, s):
        """(arrangement row, sections, segments, total length) of a song, or None when it has no arrangement."""
        arr = self.arrangement(s)
        if arr is None:
            return None
        secs = self.sections(arr)
        segs, total = performed_segments(secs)
        return arr, secs, segs, total

    def scan_length(self, s, segs, total):
        """What StagePilot's quick scan reports for a song (seek far past the end, read where Playback stops): the start of
        the song's last bar on the played clock. It matched Playback to the millisecond on 6 of 6 songs (2026-11-16)."""
        rows = self.query("select ZSTOREDACCENTS from ZSONGCLICKS where ZSONG = ?", s["z_pk"])
        if not rows:
            return None
        bars = sorted(p for t in keyed_floats(rows[0].get("storedaccents")) for p in to_performed(segs, t))
        below = [b for b in bars if b < total - 0.01]
        return r3(below[-1]) if below else None

    def song_folder(self, s):
        base = self.songs_dir()
        try:
            names = os.listdir(base)
        except OSError:
            return None
        kind, cid = s.get("contenttypeid"), s.get("contentid")
        wants = ["%s-%s-" % (kind, cid)]
        if kind == FOLDER_PAIRED_FROM:
            wants.append("%s-%s-" % (FOLDER_PAIRED_TO, cid))     # no exact folder: Playback may keep this song under the other number
        for want in wants:                                         # the exact folder always wins; the pairing is only a fallback
            hits = sorted(n for n in names if n.startswith(want))
            if hits:
                return os.path.join(base, hits[0])
        return None

    def song(self, sid):
        s = self.song_row(sid)
        if s is None:
            return None
        arr = self.arrangement(s)
        api_item = {}
        sl = self.query("select * from ZSETLIST where Z_PK = ?", s.get("setlist"))
        setlist_info = None
        if sl:
            api = self.api_data(sl[0])
            api_item = next((i for i in api.get("items", []) if i.get("setlistSongID") == sid), {})
            setlist_info = {"setlist_id": sl[0].get("setlistid"), "title": sl[0].get("title"), "performance_date": local_date(core_time(sl[0].get("performancedate")))}
        out = self.song_summary(s, api_item)
        out["setlist"] = setlist_info
        out["artwork_url"] = s.get("artworkurlstring")
        out["tempo"] = {"bpm": r3(s.get("bpm")), "bpm_original": r3(s.get("bpmoriginal")), "bpm_for_shift": r3(s.get("bpmforshift")),
                        "key_for_shift": self.key_info(s.get("keyidforshift")), "key_changes": s.get("keychanges"),
                        "measures": s.get("clicksongmeasurecount")}
        out["status"] = {"status": s.get("status"), "content_status": s.get("storedcontentstatus"), "audio_bytes": s.get("audiofilesbytes"),
                         "downloaded_bytes": s.get("audiofilesbytesdownloaded"), "rental_expires_utc": iso_utc(core_time(s.get("rentalexpirationdate"))),
                         "expires_utc": iso_utc(core_time(s.get("expiration"))), "free_rental": bool(s.get("freerental")), "unowned": bool(s.get("unowned")),
                         "stems_version": s.get("storedstemsversion"), "metadata_version": s.get("metadataversion"),
                         "has_click": bool(s.get("hasbuiltclicklocally"))}
        out["links"] = {"planning_center_song_id": api_item.get("pcSongID") or None,       # 0 in Playback means "not linked"
                        "propresenter_playlist": s.get("midipropresenterplaylist") or None, "propresenter_playlist_item": s.get("midipropresenterplaylistitem") or None,
                        "api_propresenter_playlist": api_item.get("ppPlaylist") or None, "api_propresenter_item": api_item.get("ppPlaylistItem") or None}
        out["api"] = {k: api_item.get(k) for k in ("contentType", "multiTracksType", "libraryID", "artistID", "albumID", "clickID", "bankID", "padID", "arrangementID",
                                                    "arrangementVersion", "version", "stemsVersion", "songStatus", "fileSize", "duration", "displayDuration", "rehearsalMixOnly")
                      if k in api_item}
        folder = self.song_folder(s)
        out["folder"] = os.path.basename(folder) if folder else None
        if arr is None:
            out["arrangement_detail"] = None
            return out
        _arr, secs, segs, total = self.played(s)
        stored = (arr.get("storedendtime") or 0.0) - (arr.get("storedstarttime") or 0.0)
        by_index = {g["index"]: g for g in segs}
        has_loops = any((x["loops"] or 0) > 0 or x["loop_infinite"] for x in secs)
        for x in secs:
            g = by_index.get(x["order"])
            x["performed_start"] = r3(g["perf_start"]) if g else None
            x["performed_end"] = r3(g["perf_end"]) if g else None
            x["length_s"] = r3(g["perf_end"] - g["perf_start"]) if g else 0.0
            x.pop("_pk", None)
        out["arrangement_detail"] = {
            "title": arr.get("title"), "saved_utc": iso_utc(core_time(arr.get("lastsaveddate"))), "length_s": r3(total),
            "stored_start_s": r3(arr.get("storedstarttime")), "stored_end_s": r3(arr.get("storedendtime")),
            "stored_end_gap_s": r3(stored - total),     # not 0 when Playback's stored end time disagrees with the sections (it follows the sections)
            "has_loops": has_loops, "master_volume": r3(arr.get("mastervolumelevel")),
            "end_fade": bool(arr.get("endfade")), "pad": {"include": bool(arr.get("includepad")), "use_default": bool(arr.get("usedefaultpad")),
                                                           "intro_outro_only": bool(arr.get("padintrooutroonly"))},
            "saved_arrangements": s.get("savedarrangementcount"), "sections": secs}
        out["length_s"] = r3(total)
        out["scan_length_s"] = self.scan_length(s, segs, total)
        out["tempo"]["changes"] = []
        for t in self.query("select * from ZSONGTEMPO where ZSONG = ? order by ZSTOREDTIMECODE", s["z_pk"]):
            tc = t.get("storedtimecode")
            p = effective_performed(segs, tc or 0.0)
            out["tempo"]["changes"].append({"original_s": r3(tc), "performed_s": r3(p), "bpm": r3(t.get("storedbpm"))})
        sigs = json_blob(s.get("timesignaturesdata"), [])
        out["time_signatures"] = [{"original_s": r3(t.get("time")), "performed_s": r3(effective_performed(segs, t.get("time") or 0.0)),
                                   "beats_per_bar": t.get("beatsPerBar"), "beat_unit": t.get("beatUnit")} for t in sigs if isinstance(t, dict)]
        out["stems"] = self.stems(arr)
        out["buses"] = [{"bus_id": b.get("id"), "volume": r3(b.get("volume")), "muted": bool(b.get("muted"))}
                        for b in self.query("select * from ZSONGBUS where ZARRANGEMENT = ? order by ZID", arr["z_pk"])]
        out["midi"] = [{"time_s": r3(m.get("sequencetimecode")), "note": m.get("note"), "velocity": m.get("velocity"), "channel": m.get("eventchannel"),
                        "type": m.get("storedtype"), "bus_id": m.get("busid"), "duration_s": r3(m.get("duration")), "description": text(m.get("eventdescription"))}
                       for m in self.query("select * from ZMIDIEVENT where ZSONG = ? order by ZSEQUENCETIMECODE", s["z_pk"])]
        out["cues"] = self.cues(arr, segs)
        out["pad_tracks"] = [{"title": p.get("title"), "volume": r3(p.get("volume")), "muted": bool(p.get("muted")), "pad_content_id": p.get("padcontentid")}
                             for p in self.query("select * from ZSONGPADTRACK where ZARRANGEMENT = ?", arr["z_pk"])]
        return out

    def stems(self, arr):
        out = []
        for t in self.query("select * from ZSONGTRACK where ZARRANGEMENT = ? order by ZORDERBY", arr["z_pk"]):
            meta = self.track_types.get(t.get("partid"), {})
            out.append({"order": t.get("orderby"), "title": t.get("title"), "abbreviation": t.get("storedabbreviation"), "file": t.get("filename"),
                        "muted": bool(t.get("ismuted")), "volume": r3(t.get("volume")), "click_or_guide": bool(t.get("isclickorguide")),
                        "vocal": bool(t.get("isvocal")), "included": bool(t.get("included")), "part_id": t.get("partid"), "stem_id": t.get("stemid"),
                        "bus_id": meta.get("storedbusid")})
        return out

    def cues(self, arr, segs):
        out = []
        sql = ("select c.*, x.ZSTOREDSETLISTSONGSECTIONID as sec_api from ZAUTOMATIONCUE c join ZSONGSECTION x on c.ZSONGSECTION = x.Z_PK "
               "where x.ZARRANGEMENT = ? order by c.ZSTOREDSEQUENCETIMECODE")
        for c in self.query(sql, arr["z_pk"]):
            t = c.get("storedsequencetimecode")
            p = to_performed(segs, t or 0.0)
            out.append({"name": c.get("name"), "original_s": r3(t), "performed_s": r3(p[0]) if p else None, "details": text(c.get("details")),
                        "transition_beats": c.get("transitionbeats"), "playback_section_id": c.get("sec_api")})
        return out

    def beats(self, sid, level, clock):
        s = self.song_row(sid)
        if s is None:
            return None
        rows = self.query("select * from ZSONGCLICKS where ZSONG = ?", s["z_pk"])
        if not rows:
            return {"setlist_song_id": sid, "level": level, "clock": clock, "times": [], "note": "no beat grid stored for this song"}
        times = keyed_floats(rows[0].get("stored" + level))
        arr = self.arrangement(s)
        if clock == "original" or arr is None:
            return {"setlist_song_id": sid, "level": level, "clock": "original", "count": len(times), "times": [r3(t) for t in times]}
        segs, _total = performed_segments(self.sections(arr))
        out = sorted(p for t in times for p in to_performed(segs, t))
        sig = [t for t in json_blob(s.get("timesignaturesdata"), []) if isinstance(t, dict)]
        return {"setlist_song_id": sid, "level": level, "clock": "performed", "count": len(out), "times": [r3(t) for t in out],
                "beats_per_bar": sig[0].get("beatsPerBar") if sig else None, "beat_unit": sig[0].get("beatUnit") if sig else None}

    # -- waveform
    def waveform(self, sid, pps, clock):
        s = self.song_row(sid)
        if s is None:
            return None
        folder = self.song_folder(s)
        if folder is None:
            raise LookupError("this song's folder was not found in Playback's Songs folder")
        files = []
        for n in os.listdir(folder):
            cps = columns_per_second(n)
            if cps:
                files.append((cps, n))
        if not files:
            raise LookupError("no waveform pictures stored for this song")
        pps = max(1.0, min(float(pps), max(c for c, _ in files)))
        fit = sorted(f for f in files if f[0] >= pps) or sorted(files)[-1:]
        cps, name = sorted(fit, key=lambda f: (f[0], 0 if "1x" in f[1] else 1))[0]
        w, h, cols = self.ink(os.path.join(folder, name))
        arr = self.arrangement(s)
        used, total = "original", None
        if clock == "performed" and arr is not None:
            segs, total = performed_segments(self.sections(arr))
            cols = b"".join(bytes(cols[int(round(g["start"] * cps)):int(round(g["end"] * cps))]) for g in segs)
            used = "performed"
        peaks, means = bucket(list(cols), cps / pps)
        step = len(cols) / cps / len(peaks) if peaks else None
        return {"setlist_song_id": sid, "title": s.get("title"), "clock": used, "source": name, "columns_per_second": cps, "points_per_second": r3(1.0 / step) if step else None,
                "step_s": r3(step), "length_s": r3(len(cols) / cps), "count": len(peaks), "image_height": h,
                "scale": "share of the picture's height that is drawn, 0 to 1: Playback's own display scale, not calibrated to dB",
                "peak": [round(v / h, 3) for v in peaks], "mean": [round(v / h, 3) for v in means]}

    def ink(self, path):
        """Per-column counts of a waveform picture, cached on disk next to the database copy."""
        st = os.stat(path)
        key = hashlib.sha1(("%s|%d|%d" % (path, st.st_mtime, st.st_size)).encode()).hexdigest()[:20]
        cache = self.data_path("cache", "waveform", key + ".json")
        try:
            with open(cache) as f:
                d = json.load(f)
            return d["w"], d["h"], base64.b64decode(d["cols"])
        except (OSError, ValueError, KeyError):
            pass
        w, h, cols = png_ink_columns(path)
        cols = bytes(cols)
        os.makedirs(os.path.dirname(cache), exist_ok=True)
        with open(cache + ".tmp", "w") as f:
            json.dump({"w": w, "h": h, "cols": base64.b64encode(cols).decode(), "source": os.path.basename(path)}, f)
        os.replace(cache + ".tmp", cache)
        return w, h, cols

    # -- outputs (how the stems are routed to the sound card)
    def outputs(self):
        devices = [{"id": d["z_pk"], "name": d.get("name"), "channels": d.get("channelcount")} for d in self.query("select * from ZAUDIODEVICE")]
        chan = {c["z_pk"]: c for c in self.query("select * from ZOUTPUTCHANNEL")}
        buses = []
        for b in self.query("select * from ZGLOBALBUS order by ZAUDIODEVICE, ZORDER"):
            c = chan.get(b.get("outputchannel"), {})
            buses.append({"device_id": b.get("audiodevice"), "type": b.get("type"), "order": b.get("order"), "volume": r3(b.get("volume")),
                          "muted": bool(b.get("ismuted")), "output_channel": c.get("name"), "output_number": (c.get("number") + 1) if c.get("number") is not None else None})
        return {"devices": devices, "buses": buses}

    # -- history of changes to this week's songs
    def history_file(self):
        return self.data_path("history.jsonl")

    def load_history(self):
        last = {}
        try:
            with open(self.history_file()) as f:
                for line in f:
                    try:
                        r = json.loads(line)
                    except ValueError:
                        continue
                    last[(r.get("setlist_id"), r.get("setlist_song_id"))] = r.get("digest")
        except OSError:
            pass
        self.history_last = last

    def record_history(self):
        if not CFG["history"]:
            return 0
        written, now = 0, time.time()
        for sl in self.query("select * from ZSETLIST"):
            perf = core_time(sl.get("performancedate"))
            if perf is None or abs(now - perf) > CFG["history_days"] * 86400:
                continue
            for s in self.song_rows("where s.ZSETLIST = ? order by s.ZORDER", sl["z_pk"]):
                arr = self.arrangement(s)
                secs = [[x["type_id"], x["orig_start"], x["orig_end"], x["trim_start"], x["trim_end"], x["loops"]] for x in self.sections(arr)] if arr else []
                state = {"key": self.key_info(s.get("keyid"))["name"], "key_original": self.key_info(s.get("keyidoriginal"))["name"], "bpm": r3(s.get("bpm")),
                         "arrangement": arr.get("title") if arr else None, "stored_end_s": r3(arr.get("storedendtime")) if arr else None,
                         "length_s": r3(performed_segments(self.sections(arr))[1]) if arr else None, "sections": secs}
                digest = hashlib.sha1(json.dumps(state, sort_keys=True).encode()).hexdigest()[:16]
                ident = (sl.get("setlistid"), s.get("setlistsongid"))
                if self.history_last.get(ident) == digest:
                    continue
                rec = {"t": iso_utc(now), "setlist_id": ident[0], "setlist_title": sl.get("title"), "performance_date": local_date(perf),
                       "setlist_song_id": ident[1], "title": s.get("title"), "digest": digest}
                rec.update(state)
                os.makedirs(CFG["data_dir"], exist_ok=True)
                with open(self.history_file(), "a") as f:
                    f.write(json.dumps(rec, separators=(",", ":")) + "\n")
                self.history_last[ident] = digest
                written += 1
        return written

    def history(self, setlist_id=None, song_id=None):
        out = []
        try:
            with open(self.history_file()) as f:
                for line in f:
                    try:
                        r = json.loads(line)
                    except ValueError:
                        continue
                    if setlist_id is not None and r.get("setlist_id") != setlist_id:
                        continue
                    if song_id is not None and r.get("setlist_song_id") != song_id:
                        continue
                    out.append(r)
        except OSError:
            pass
        return out

    # -- background work
    def prefetch(self):
        """Decode the waveform pictures of the newest setlists once, so the first request is quick."""
        if not CFG["prefetch_waveforms"]:
            return
        for sl in self.query("select * from ZSETLIST order by ZPERFORMANCEDATE desc limit ?", CFG["prefetch_setlists"]):
            for s in self.song_rows("where s.ZSETLIST = ?", sl["z_pk"]):
                key = (s.get("setlistsongid"), self.generation)
                if key in self.prefetch_done:
                    continue
                self.prefetch_done.add(key)
                try:
                    self.waveform(s.get("setlistsongid"), 32, "performed")
                except (LookupError, ValueError, OSError, zlib.error):
                    pass

    def watch_loop(self):
        self.load_history()
        while True:
            try:
                self.refresh(force=True)
                if self.copy and self.handled != self.generation:
                    self.handled = self.generation
                    n = self.record_history()
                    if n:
                        log.info("history: %d song state(s) changed", n)
                    self.prefetch()
            except Exception:
                log.exception("watch loop")
            time.sleep(CFG["watch_interval_s"])

    # -- health
    def health(self):
        # While macOS holds back the first read (its data-access question is open), a copy can wait a long time for the lock:
        # answer at once with "waiting" so the installer and StagePilot see an agent that is up and only waiting for the answer.
        if not self.lock.acquire(timeout=1.0):
            return dict({"ok": True, "version": __version__, "auth": auth_label(), "database": "waiting",
                         "detail": "waiting for macOS to answer the data-access question, or for a copy of Playback's database to finish",
                         "playback_remote": REMOTE.status(), "lyrics_bus": LYRICS.status()}, **update_health(), **RES.health())
        try:
            return self._health()
        finally:
            self.lock.release()

    def _health(self):
        self.refresh()
        body = {"ok": True, "version": __version__, "auth": auth_label(), "database": self.error or ("ok" if self.copy else "not read yet"), "detail": self.detail}
        body.update(update_health())
        body.update(RES.health())
        if self.copy:
            body["database_updated_utc"] = iso_utc(self.changed_at)
            # an opaque token: it differs whenever Playback's database changed since the last time, so a client can ask /health
            # cheaply and read the library again only when the token is new (compare it for equality, it is not a number to order)
            body["library_revision"] = hashlib.sha1(repr(self.sig).encode()).hexdigest()[:12]
            try:
                body["setlists"] = self.query("select count(*) as n from ZSETLIST")[0]["n"]
                body["songs"] = self.query("select count(*) as n from ZSONG")[0]["n"]
            except Exception as e:
                body["detail"] = str(e)
        try:
            body["playback_running"] = subprocess.run(["/usr/bin/pgrep", "-x", CFG["process_name"]], capture_output=True, timeout=3).returncode == 0
        except Exception:
            body["playback_running"] = None
        body["songs_folder"] = os.path.isdir(self.songs_dir())
        body["playback_remote"] = REMOTE.status(body["playback_running"])
        body["lyrics_bus"] = LYRICS.status()
        return body


def update_health():
    """What /health says about self-updates: that this helper can do it, and why the last one did not stay (when it did not)."""
    body = {"updater": UPDATER_LEVEL}
    error = last_update_error(APP_DIR)
    if error:
        body["last_update_error"] = error
    return body


LIB = Library()


# ---------------------------------------------------------------- remote_switch: Playback's Remote Connections
# Playback keeps "Allow Remote Connections" in memory only: it is off again after every restart of Playback, and port 8080
# accepts connections only while it is on. When an authenticated request arrives and 8080 is closed, the helper presses that one
# switch through System Events (the macOS accessibility interface). Everything it reads or presses is named below; arguments go
# to the script as arguments, never into its text. It never touches Settings, Playback Sync, Network or Log Out, never clicks
# while a sheet or dialog is open, and always leaves the menu closed.
REMOTE_SCRIPT = r"""
property pbProc : ""
property pbPort : "8080"
property pbRow : "Playback Remote"
property pbBox : "Allow Remote Connections"
property pbDeadline : missing value

on run argv
	set my pbProc to item 1 of argv
	set runMode to item 2 of argv
	set hamburgerNames to paragraphs of (item 3 of argv)
	set closeNames to paragraphs of (item 4 of argv)
	set my pbRow to item 5 of argv
	set my pbBox to item 6 of argv
	set recipe to my parseInts(item 7 of argv)
	set my pbPort to item 8 of argv
	set my pbDeadline to (current date) + ((item 9 of argv) as integer)
	set outcome to "error|0|the script did not run"
	try
		tell application "System Events"
			if not (exists process (my pbProc)) then return "playback_not_running|closed"
		end tell
		if runMode is "close" then
			return "close|" & (my closeMenu(closeNames, recipe))
		end if
		set outcome to my doSwitch(hamburgerNames, closeNames, recipe)
	on error errMsg number errNum
		set outcome to "error|" & errNum & "|" & errMsg
	end try
	set closedState to "unknown"
	try
		set closedState to my closeMenu(closeNames, recipe)
	end try
	return outcome & "|" & closedState
end run

on doSwitch(hamburgerNames, closeNames, recipe)
	if (my countWindows()) is 0 then return "no_window"
	if my dialogOpen() then return "dialog_open"
	if (my findElement("AXButton", {"DONE"})) is not missing value then return "edit_mode"
	if my portOpen() then return "already_on"
	set rowEl to my findElement("AXStaticText", {my pbRow})
	if rowEl is missing value then
		set hamburger to my findElement("AXButton", hamburgerNames)
		if hamburger is not missing value then
			my pressElement(hamburger)
			set rowEl to my waitFor("AXStaticText", {my pbRow}, 2)
		end if
		if rowEl is missing value and (count of recipe) is 6 then
			if my clickPoint(item 3 of recipe, item 4 of recipe, item 1 of recipe, item 2 of recipe) then
				set rowEl to my waitFor("AXStaticText", {my pbRow}, 3)
			end if
		end if
		if rowEl is missing value then
			if hamburger is missing value then return "no_hamburger"
			return "no_remote_row"
		end if
	end if
	if my dialogOpen() then return "dialog_open"
	my pressElement(rowEl)
	set boxEl to my waitFor("AXCheckBox", {my pbBox}, 2)
	if boxEl is missing value then
		my clickElement(rowEl)
		set boxEl to my waitFor("AXCheckBox", {my pbBox}, 3)
	end if
	if boxEl is missing value then return "no_checkbox"
	set wasOn to my checkboxIsOn(boxEl)
	if not wasOn then
		my pressElement(boxEl)
		delay 0.4
	end if
	set pollUntil to (current date) + 5
	repeat while (current date) < pollUntil and (current date) < (my pbDeadline)
		if my portOpen() then
			if wasOn then return "ui_on"
			return "switched"
		end if
		delay 0.4
	end repeat
	return "not_listening"
end doSwitch

on closeMenu(closeNames, recipe)
	if my dialogOpen() then return "dialog_open"
	repeat 5 times
		if (my findElement("AXStaticText", {my pbRow})) is missing value then return "closed"
		set backEl to my findElement("AXButton", {"Back"})
		if backEl is not missing value then
			my pressElement(backEl)
		else
			set closeEl to my findElement("AXButton", closeNames)
			if closeEl is not missing value then
				my pressElement(closeEl)
			else if (count of recipe) is 6 then
				my clickPoint(item 5 of recipe, item 6 of recipe, item 1 of recipe, item 2 of recipe)
			end if
		end if
		delay 0.6
	end repeat
	if (my findElement("AXStaticText", {my pbRow})) is missing value then return "closed"
	return "open"
end closeMenu

on parseInts(t)
	set out to {}
	if t is "" then return out
	set oldDelims to AppleScript's text item delimiters
	set AppleScript's text item delimiters to ","
	set parts to text items of t
	set AppleScript's text item delimiters to oldDelims
	repeat with part in parts
		set end of out to ((contents of part) as integer)
	end repeat
	return out
end parseInts

on countWindows()
	tell application "System Events"
		tell process (my pbProc)
			return count of windows
		end tell
	end tell
end countWindows

on allElements()
	set out to {}
	tell application "System Events"
		tell process (my pbProc)
			repeat with w in windows
				try
					set out to out & (entire contents of w)
				end try
			end repeat
		end tell
	end tell
	return out
end allElements

on dialogOpen()
	tell application "System Events"
		tell process (my pbProc)
			repeat with w in windows
				try
					if (count of sheets of w) > 0 then return true
				end try
				try
					set sr to subrole of w
					if sr is "AXDialog" or sr is "AXSystemDialog" then return true
				end try
			end repeat
		end tell
	end tell
	return false
end dialogOpen

on findElement(roleName, names)
	set els to my allElements()
	repeat with e in els
		try
			tell application "System Events"
				if (role of e) is roleName then
					set labels to {}
					try
						set end of labels to ((name of e) as text)
					end try
					try
						set end of labels to ((description of e) as text)
					end try
					try
						set end of labels to ((title of e) as text)
					end try
					try
						set end of labels to ((value of e) as text)
					end try
					repeat with n in names
						set wanted to (contents of n) as text
						if wanted is not "" and labels contains wanted then return contents of e
					end repeat
				end if
			end tell
		end try
	end repeat
	return missing value
end findElement

on waitFor(roleName, names, seconds)
	set untilTime to (current date) + seconds
	repeat
		set found to my findElement(roleName, names)
		if found is not missing value then return found
		if (current date) > untilTime or (current date) > (my pbDeadline) then return missing value
		delay 0.3
	end repeat
end waitFor

on pressElement(e)
	tell application "System Events"
		try
			perform action "AXPress" of e
			return true
		end try
	end tell
	return my clickElement(e)
end pressElement

on clickElement(e)
	tell application "System Events"
		try
			set {px, py} to position of e
			set {sx, sy} to size of e
			click at {px + (sx div 2), py + (sy div 2)}
			return true
		end try
	end tell
	return false
end clickElement

on checkboxIsOn(boxEl)
	tell application "System Events"
		try
			return ((value of boxEl) as text) is "1"
		end try
	end tell
	return false
end checkboxIsOn

on clickPoint(px, py, refW, refH)
	tell application "System Events"
		try
			tell process (my pbProc)
				set {wx, wy} to position of window 1
				set {ww, wh} to size of window 1
			end tell
			if wx < -4 or wx > 4 or wy < -4 or wy > 40 then return false
			if ww < refW * 0.96 or ww > refW * 1.04 or wh < refH * 0.9 or wh > refH * 1.04 then return false
			click at {px, py}
			return true
		end try
	end tell
	return false
end clickPoint

on portOpen()
	try
		do shell script "/usr/bin/nc -z -w 1 127.0.0.1 " & quoted form of (my pbPort)
		return true
	on error
		return false
	end try
end portOpen
"""

REMOTE_NEEDS_PERMISSION = ("-25211", "-1719", "-1743", "assistive access", "not authorized to send apple events")
REMOTE_MESSAGES = {
    "auto_off": "Switching Remote Connections on by itself is turned off in the helper's settings.",
    "off": "Remote Connections is off in Playback; the Library Link switches it on at the next request.",
    "switching": "The Library Link is switching Remote Connections on in Playback.",
    "playback_not_running": "Playback is not running on this Mac.",
    "needs_permission": "Click Allow in the macOS window, or open System Settings > Privacy & Security > Accessibility and switch on Playback Library.",
    "idle": "Someone is using this Mac, so the Library Link waits before touching Playback.",
    "edit_mode": "Playback is in Edit mode, so the Library Link leaves it alone.",
    "dialog_open": "A window or dialog is open in Playback, so the Library Link leaves it alone.",
    "no_osascript": "This Mac has no osascript, so Remote Connections cannot be switched on by itself.",
    "no_window": "Playback has no open window, so the Remote Connections switch could not be reached.",
    "no_hamburger": "The Library Link could not find the menu button in Playback's window.",
    "no_remote_row": "The Library Link opened Playback's menu but did not find Playback Remote in it.",
    "no_checkbox": "The Library Link did not find the Allow Remote Connections switch in Playback.",
    "not_listening": "Allow Remote Connections is switched on in Playback but its port is not answering yet.",
    "timeout": "Playback's window answered too slowly (step: %s).",
    "menu_open": "The Library Link could not close Playback's menu again.",
    "error": "The Library Link could not switch Remote Connections on in Playback.",
}


def remote_opt(name):
    return CFG.get(name, DEFAULTS[name])


# ---------------------------------------------------------------- remote_switch (0.5.3): the walk through Playback's window, natively
# 0.5.0-0.5.2 drove Playback through System Events (AppleScript). On Playback 8.5.4 its window has ~320 accessibility elements and every
# System Events query costs ~35 ms, so one search took ~20 s and the switch needed 60 s or more: it could never finish inside the
# 35 s hard stop. 0.5.3 walks the same elements through the accessibility API itself (ctypes, a few tenths of a millisecond per
# call), one tree walk per step, and reads names only for the elements of the wanted role. It runs in a short-lived child process
# (`python3 playback_library.py ax-switch MODE BUDGET`) started like osascript was, so macOS attributes it to the same app, the
# hard stop can kill it, a hung Playback cannot block the agent, and it sees the permission as it is NOW (a long-running process can
# keep an old answer). The AppleScript above stays as the fallback only when the native path cannot load (not a Mac, a framework
# that will not open).
AX_STEPS = ("find_menu", "open_row", "press_box", "port", "close")
AX_ROLE_BUTTON, AX_ROLE_TEXT, AX_ROLE_BOX, AX_ROLE_SHEET = "AXButton", "AXStaticText", "AXCheckBox", "AXSheet"
AX_NEVER_PRESS = ("sync", "network", "log out", "logout", "sign out")     # the top-right guess never presses these
AX_API_DISABLED = -25211                                                              # kAXErrorAPIDisabled: no permission (now)
AX_MAX_NODES = 4000


class AXError(Exception):
    def __init__(self, number, message=""):
        Exception.__init__(self, message or "accessibility error %s" % number)
        self.number = number


class AXOutOfTime(Exception):
    def __init__(self, step):
        Exception.__init__(self, step)
        self.step = step


class AXNative:
    """The accessibility calls the walk needs, through ctypes. Raises OSError when they cannot be had (not a Mac, a framework that
    will not load): the caller then falls back to the AppleScript. Every element handed out stays retained until `close()`."""

    UTF8 = 0x08000100
    CG_POINT, CG_SIZE = 1, 2

    def __init__(self, pid, loader=None, messaging_timeout=2.0):
        if loader is None and sys.platform != "darwin":
            raise OSError("not macOS")
        try:
            load = loader or ctypes.CDLL
            self.ax, self.cf = load(AX_FRAMEWORK), load(CF_FRAMEWORK)
            self.cg = self.ax                                   # CoreGraphics' event calls are re-exported by ApplicationServices
            self._declare()
        except Exception as e:
            raise OSError("the accessibility calls cannot be loaded: %s" % e)
        self.held, self.names = [], {}
        self.own_input = None                       # unix seconds of the last click or wheel turn made here (macOS counts them as input)
        self.pid = int(pid)
        self.app = self.ax.AXUIElementCreateApplication(int(pid))
        if not self.app:
            raise OSError("no accessibility element for process %s" % pid)
        self.held.append(self.app)
        self.ax.AXUIElementSetMessagingTimeout(self.app, messaging_timeout)

    class _Point(ctypes.Structure):
        _fields_ = [("x", ctypes.c_double), ("y", ctypes.c_double)]

    class _Size(ctypes.Structure):
        _fields_ = [("w", ctypes.c_double), ("h", ctypes.c_double)]

    def _declare(self):
        v, i32, c = ctypes.c_void_p, ctypes.c_int32, ctypes
        ax, cf, cg = self.ax, self.cf, self.cg
        ax.AXUIElementCreateApplication.restype, ax.AXUIElementCreateApplication.argtypes = v, [c.c_int32]
        ax.AXUIElementCopyAttributeValue.restype, ax.AXUIElementCopyAttributeValue.argtypes = i32, [v, v, c.POINTER(v)]
        ax.AXUIElementPerformAction.restype, ax.AXUIElementPerformAction.argtypes = i32, [v, v]
        ax.AXUIElementSetMessagingTimeout.restype, ax.AXUIElementSetMessagingTimeout.argtypes = i32, [v, c.c_float]
        ax.AXValueGetValue.restype, ax.AXValueGetValue.argtypes = c.c_bool, [v, c.c_int, v]
        cf.CFStringCreateWithCString.restype, cf.CFStringCreateWithCString.argtypes = v, [v, c.c_char_p, c.c_uint32]
        cf.CFRelease.restype, cf.CFRelease.argtypes = None, [v]
        cf.CFRetain.restype, cf.CFRetain.argtypes = v, [v]
        cf.CFGetTypeID.restype, cf.CFGetTypeID.argtypes = c.c_ulong, [v]
        for name in ("CFStringGetTypeID", "CFArrayGetTypeID", "CFNumberGetTypeID", "CFBooleanGetTypeID"):
            getattr(cf, name).restype, getattr(cf, name).argtypes = c.c_ulong, []
        cf.CFStringGetLength.restype, cf.CFStringGetLength.argtypes = c.c_long, [v]
        cf.CFStringGetMaximumSizeForEncoding.restype, cf.CFStringGetMaximumSizeForEncoding.argtypes = c.c_long, [c.c_long, c.c_uint32]
        cf.CFStringGetCString.restype, cf.CFStringGetCString.argtypes = c.c_bool, [v, c.c_char_p, c.c_long, c.c_uint32]
        cf.CFArrayGetCount.restype, cf.CFArrayGetCount.argtypes = c.c_long, [v]
        cf.CFArrayGetValueAtIndex.restype, cf.CFArrayGetValueAtIndex.argtypes = v, [v, c.c_long]
        cf.CFNumberGetValue.restype, cf.CFNumberGetValue.argtypes = c.c_bool, [v, c.c_int, v]
        cf.CFBooleanGetValue.restype, cf.CFBooleanGetValue.argtypes = c.c_bool, [v]
        ax.AXUIElementSetAttributeValue.restype, ax.AXUIElementSetAttributeValue.argtypes = i32, [v, v, v]
        ax.AXUIElementCreateSystemWide.restype, ax.AXUIElementCreateSystemWide.argtypes = v, []
        ax.AXUIElementCopyElementAtPosition.restype, ax.AXUIElementCopyElementAtPosition.argtypes = i32, [v, c.c_float, c.c_float, c.POINTER(v)]
        ax.AXUIElementGetPid.restype, ax.AXUIElementGetPid.argtypes = i32, [v, c.POINTER(i32)]
        cg.CGEventCreateMouseEvent.restype, cg.CGEventCreateMouseEvent.argtypes = v, [v, c.c_uint32, AXNative._Point, c.c_uint32]
        cg.CGEventPost.restype, cg.CGEventPost.argtypes = None, [c.c_uint32, v]

    # -- CoreFoundation helpers
    def _key(self, name):
        key = self.names.get(name)
        if key is None:
            key = self.cf.CFStringCreateWithCString(None, name.encode(), self.UTF8)
            self.names[name] = key
        return key

    def _copy(self, element, attribute):
        out = ctypes.c_void_p()
        err = self.ax.AXUIElementCopyAttributeValue(element, self._key(attribute), ctypes.byref(out))
        if err != 0 or not out.value:
            if err == AX_API_DISABLED:
                raise AXError(err, "accessibility is not allowed for this process")
            return None
        return out.value

    def _text(self, ref):
        cf = self.cf
        kind = cf.CFGetTypeID(ref)
        if kind == cf.CFStringGetTypeID():
            size = cf.CFStringGetMaximumSizeForEncoding(cf.CFStringGetLength(ref), self.UTF8) + 1
            buffer = ctypes.create_string_buffer(size)
            return buffer.value.decode("utf-8", "replace") if cf.CFStringGetCString(ref, buffer, size, self.UTF8) else None
        if kind == cf.CFNumberGetTypeID():
            number = ctypes.c_int64()
            return str(number.value) if cf.CFNumberGetValue(ref, 4, ctypes.byref(number)) else None      # kCFNumberSInt64Type
        if kind == cf.CFBooleanGetTypeID():
            return "1" if cf.CFBooleanGetValue(ref) else "0"
        return None

    def text(self, element, attribute):
        ref = self._copy(element, attribute)
        if ref is None:
            return None
        try:
            return self._text(ref)
        finally:
            self.cf.CFRelease(ref)

    def _elements(self, element, attribute):
        ref = self._copy(element, attribute)
        if ref is None:
            return []
        try:
            if self.cf.CFGetTypeID(ref) != self.cf.CFArrayGetTypeID():
                return []
            out = []
            for index in range(self.cf.CFArrayGetCount(ref)):
                item = self.cf.CFArrayGetValueAtIndex(ref, index)
                if item:
                    self.held.append(self.cf.CFRetain(item))
                    out.append(item)
            return out
        finally:
            self.cf.CFRelease(ref)

    # -- what the walk uses
    def windows(self):
        return self._elements(self.app, "AXWindows")

    def children(self, element):
        return self._elements(element, "AXChildren")

    def role(self, element):
        return self.text(element, "AXRole") or ""

    def subrole(self, element):
        return self.text(element, "AXSubrole") or ""

    def labels(self, element):
        return [t for t in (self.text(element, a) for a in ("AXTitle", "AXDescription", "AXValue")) if t]

    def value(self, element):
        return self.text(element, "AXValue")

    def _struct(self, element, attribute, kind, shape):
        ref = self._copy(element, attribute)
        if ref is None:
            return None
        try:
            box = shape()
            return box if self.ax.AXValueGetValue(ref, kind, ctypes.byref(box)) else None
        finally:
            self.cf.CFRelease(ref)

    def frame(self, element):
        """(x, y, width, height) in screen points, or None."""
        position = self._struct(element, "AXPosition", self.CG_POINT, self._Point)
        size = self._struct(element, "AXSize", self.CG_SIZE, self._Size)
        return (position.x, position.y, size.w, size.h) if position and size else None

    def press(self, element):
        return self.perform(element, "AXPress")

    def perform(self, element, action):
        return self.ax.AXUIElementPerformAction(element, self._key(action)) == 0

    def identifier(self, element):
        """The element's AXIdentifier (Playback names its buttons and cells with them), or None."""
        return self.text(element, "AXIdentifier")

    def enabled(self, element):
        return self.text(element, "AXEnabled") == "1"

    def frontmost(self):
        """True when Playback is the front application."""
        return self.text(self.app, "AXFrontmost") == "1"

    def activate(self):
        """Brings Playback to the front (the only thing this changes is which application has the keyboard); True when it was accepted."""
        yes = ctypes.c_void_p.in_dll(self.cf, "kCFBooleanTrue")
        return self.ax.AXUIElementSetAttributeValue(self.app, self._key("AXFrontmost"), yes.value) == 0

    def pid_at(self, x, y):
        """The process id of the element on screen at this point (what a click there would hit), or None when macOS cannot say."""
        system = self.ax.AXUIElementCreateSystemWide()
        if not system:
            return None
        self.held.append(system)
        out = ctypes.c_void_p()
        if self.ax.AXUIElementCopyElementAtPosition(system, x, y, ctypes.byref(out)) != 0 or not out.value:
            return None
        self.held.append(out.value)
        pid = ctypes.c_int32()
        return pid.value if self.ax.AXUIElementGetPid(out.value, ctypes.byref(pid)) == 0 else None

    def click(self, element):
        """A left click on the middle of the element (what the AppleScript did when AXPress was refused)."""
        box = self.frame(element)
        if not box:
            return False
        return self.click_point(box[0] + box[2] / 2.0, box[1] + box[3] / 2.0)
    def click_point(self, x, y):
        """A left click at a screen point (the close control of Playback's menu is a bare overlay the accessibility tree does not name)."""
        point = self._Point(x, y)
        for kind in (1, 2):                                                    # left mouse down, left mouse up
            event = self.cg.CGEventCreateMouseEvent(None, kind, point, 0)
            if not event:
                return False
            self.cg.CGEventPost(0, event)                                      # kCGHIDEventTap
            self.cf.CFRelease(event)
        self.own_input = time.time()
        return True

    # -- the pointer and the scroll wheel: only for a list that no accessibility action scrolls (AXLyricsBus.wheel)
    def _pointer_calls(self):
        """Declared on first use, so a Mac without one of these calls loses only the wheel; False there."""
        v, c, cg = ctypes.c_void_p, ctypes, self.cg
        try:
            cg.CGEventCreate.restype, cg.CGEventCreate.argtypes = v, [v]
            cg.CGEventGetLocation.restype, cg.CGEventGetLocation.argtypes = AXNative._Point, [v]
            cg.CGWarpMouseCursorPosition.restype, cg.CGWarpMouseCursorPosition.argtypes = c.c_int32, [AXNative._Point]
            cg.CGEventCreateScrollWheelEvent.restype = v
            cg.CGEventCreateScrollWheelEvent.argtypes = [v, c.c_uint32, c.c_uint32, c.c_int32]
        except AttributeError:
            return False
        return True

    def pointer(self):
        """Where the mouse pointer is (x, y) in screen points, or None."""
        event = self.cg.CGEventCreate(None) if self._pointer_calls() else None
        if not event:
            return None
        try:
            point = self.cg.CGEventGetLocation(event)
            return point.x, point.y
        finally:
            self.cf.CFRelease(event)

    def move_pointer(self, x, y):
        """Puts the pointer at a screen point; nothing is clicked."""
        return self._pointer_calls() and self.cg.CGWarpMouseCursorPosition(self._Point(x, y)) == 0

    def scroll_wheel(self, distance):
        """One turn of the wheel where the pointer is: `distance` points further down the list (up when negative)."""
        event = self.cg.CGEventCreateScrollWheelEvent(None, 0, 1, -int(distance)) if self._pointer_calls() else None      # 0: in pixels
        if not event:
            return False
        self.cg.CGEventPost(0, event)                                          # kCGHIDEventTap
        self.cf.CFRelease(event)
        self.own_input = time.time()
        return True

    def close(self):
        for ref in self.held:
            try:
                self.cf.CFRelease(ref)
            except Exception:
                pass
        self.held = []


class AXWalk:
    """One tree walk: every element of every window with its role, nothing else read. Names are read later, only for the
    candidates of the wanted role."""

    def __init__(self, windows, elements, dialog):
        self.windows, self.elements, self.dialog = windows, elements, dialog
        self.names = {}                      # element -> its labels, read at most once per walk


class AXSwitcher:
    """Switches Playback's Allow Remote Connections on through an accessibility API (`api`: AXNative, or a fake in the tests).
    The same guards and the same replies as the AppleScript: `switched`, `already_on`, `ui_on`, `edit_mode`, `dialog_open`,
    `no_window`, `no_hamburger`, `no_remote_row`, `no_checkbox`, `not_listening`; a run that ran out of its budget says
    `timeout|<step>`. Always ends by closing the menu. One tree walk per step; the list is reused until something was pressed.
    Writes `running <step>` when a step starts and `step <name> <seconds>` when it ends through `emit`, so a killed run still
    says where it was."""

    def __init__(self, api, port_open, clock=None, sleep=None, emit=None, hamburger_names=(), close_names=(), row="Playback Remote",
                 box="Allow Remote Connections", budget=21.0, port_wait=5.0, recipe=None):
        self.api, self.port_open = api, port_open
        self.clock, self.sleep = clock or time.monotonic, sleep or time.sleep
        self.emit = emit or (lambda line: None)
        self.hamburger_names, self.close_names = list(hamburger_names), list(close_names)
        self.row, self.box, self.port_wait = row, box, port_wait
        self.recipe = recipe                       # {"screen": [w, h], "close": [x, y]} on a screen that size: where the close control is
        self.started = self.clock()
        self.deadline = self.started + budget
        self.limit = self.deadline
        self.steps, self.step, self.step_started = [], None, None
        self.walks, self.cached = 0, None

    # -- steps and time
    def begin(self, name):
        self.end()
        self.step, self.step_started = name, self.clock()
        self.emit("running %s" % name)

    def end(self):
        if self.step is not None:
            seconds = max(0.0, self.clock() - self.step_started)
            self.steps.append((self.step, seconds))
            self.emit("step %s %.2f" % (self.step, seconds))
        self.step = None

    def tick(self):
        if self.clock() > self.limit:
            raise AXOutOfTime(self.step or "start")

    def pause(self, seconds):
        self.tick()
        self.sleep(seconds)

    # -- the tree
    def walk(self):
        """One pass over every window, role only. The result is kept until something is pressed."""
        if self.cached is not None:
            return self.cached
        self.walks += 1
        windows = self.api.windows()
        elements, dialog, queue = [], False, [(w, 0) for w in windows]
        for w in windows:
            if self.api.subrole(w) in ("AXDialog", "AXSystemDialog"):
                dialog = True
        while queue:
            element, depth = queue.pop(0)
            self.tick()
            for child in self.api.children(element):
                self.tick()
                role = self.api.role(child)
                if role == AX_ROLE_SHEET:
                    dialog = True
                elements.append((child, role))
                if len(elements) >= AX_MAX_NODES:
                    queue = []
                    break
                queue.append((child, depth + 1))
        self.cached = AXWalk(windows, elements, dialog)
        return self.cached

    def changed(self):
        self.cached = None

    def find(self, walk, role, names):
        """The first element of `role` that carries one of `names` as its title, description or value. Names are read only for
        the elements of that role, once each; the names are tried in the given order."""
        labelled = [(e, self.labels_of(walk, e)) for e, r in walk.elements if r == role]
        for wanted in names:
            if not wanted:
                continue
            for element, labels in labelled:
                if wanted in labels:
                    return element
        return None

    def labels_of(self, walk, element):
        if element not in walk.names:
            walk.names[element] = self.api.labels(element)
        return walk.names[element]

    def find_menu_button(self, walk):
        """The menu button: a button named like the configured names, else the one in the top-right corner of the window."""
        button = self.find(walk, AX_ROLE_BUTTON, self.hamburger_names)
        if button is not None or not walk.windows:
            return button
        window = self.api.frame(walk.windows[0])
        if not window:
            return None
        best = None
        for element, role in walk.elements:
            if role != AX_ROLE_BUTTON:
                continue
            box = self.api.frame(element)
            if not box or box[1] > window[1] + 160 or box[0] + box[2] < window[0] + window[2] * 0.85:
                continue
            if any(bad in " ".join(self.labels_of(walk, element)).lower() for bad in AX_NEVER_PRESS):
                continue
            if best is None or (box[0] + box[2], -box[1]) > (best[0], -best[1]):
                best = (box[0] + box[2], box[1], element)
        return best[2] if best else None

    def find_row(self, walk):
        """The "Playback Remote" row of Playback's settings list: a button on Playback 8.5.4, static text on older builds."""
        return self.find(walk, AX_ROLE_TEXT, [self.row]) or self.find(walk, AX_ROLE_BUTTON, [self.row])
    def wait_for(self, role, names, seconds):
        until = self.clock() + seconds
        while True:
            found = self.find_row(self.walk()) if role == "row" else self.find(self.walk(), role, names)
            if found is not None:
                return found
            if self.clock() > until:
                return None
            self.changed()
            self.pause(0.25)

    def press(self, element):
        self.changed()
        if self.api.press(element):
            return True
        return bool(self.api.click(element))

    # -- the switch
    def switch(self):
        self.begin("find_menu")
        walk = self.walk()
        if not walk.windows:
            return "no_window"
        if walk.dialog:
            return "dialog_open"
        if self.find(walk, AX_ROLE_BUTTON, ["DONE"]) is not None:
            return "edit_mode"
        if self.port_open():
            return "already_on"
        row = self.find_row(walk)
        if row is None and self.find(walk, AX_ROLE_BOX, [self.box]) is None:
            walk = self.leave_sub_screen(walk)                   # a person left another screen of the menu open: Back to the list
            row = self.find_row(walk)
        hamburger = None
        if row is None and self.find(walk, AX_ROLE_BOX, [self.box]) is None:
            hamburger = self.find_menu_button(walk)
            if hamburger is None:
                return "no_hamburger"
        self.begin("open_row")
        if row is None and hamburger is not None:
            self.press(hamburger)
            row = self.wait_for("row", [self.row], 2.5)
            if row is None:
                return "no_remote_row"
        if self.walk().dialog:
            return "dialog_open"
        if row is not None:
            self.press(row)
        box = self.wait_for(AX_ROLE_BOX, [self.box], 3.0)
        if box is None:
            return "no_checkbox"
        self.begin("press_box")
        was_on = (self.api.value(box) or "") == "1"
        if not was_on:
            self.press(box)
            self.pause(0.3)
        self.begin("port")
        until = min(self.clock() + self.port_wait, self.deadline)
        while True:
            if self.port_open():
                return "ui_on" if was_on else "switched"
            if self.clock() >= until:
                return "not_listening"
            self.pause(0.3)

    def leave_sub_screen(self, walk):
        """Press Back while the menu shows a sub screen (up to three times); the list with its row, or a closed menu, is what is left."""
        for _ in range(3):
            back = self.find(walk, AX_ROLE_BUTTON, ["Back"])
            if back is None:
                break
            self.press(back)
            self.pause(0.5)
            walk = self.walk()
            if self.find_row(walk) is not None:
                break
        return walk
    def click_close(self, walk):
        """The settings list has no named close control: click the X where it sits in the window (the recipe is for a window of `screen` size)."""
        recipe = self.recipe or {}
        if not walk.windows or not recipe.get("close") or not recipe.get("screen"):
            return False
        window = self.api.frame(walk.windows[0])
        if not window or not recipe["screen"][0] or not recipe["screen"][1]:
            return False
        x = window[0] + recipe["close"][0] * window[2] / float(recipe["screen"][0])
        y = window[1] + recipe["close"][1] * window[3] / float(recipe["screen"][1])
        return bool(self.api.click_point(x, y))
    def menu_is_open(self, walk):
        """Playback's side panel is open when its Back button shows (a sub screen) or the settings list with its "Playback Remote" row does."""
        return self.find(walk, AX_ROLE_BUTTON, ["Back"]) is not None or self.find_row(walk) is not None
    def close_menu(self):
        """Leave Playback's menu closed: Back out of a sub screen, then press the settings button again (it toggles the list), up to six tries.
        Returns closed | open | dialog_open."""
        self.begin("close")
        self.limit = self.deadline + 3.0          # a run that ran out of time still gets these seconds to close the menu
        for _ in range(6):
            walk = self.walk()
            if walk.dialog:
                return "dialog_open"
            if not self.menu_is_open(walk):
                return "closed"
            target = self.find(walk, AX_ROLE_BUTTON, ["Back"]) or self.find(walk, AX_ROLE_BUTTON, self.close_names)
            if target is not None:
                self.press(target)
            else:
                self.click_close(walk)
            self.pause(0.5)
            self.changed()
        return "closed" if not self.menu_is_open(self.walk()) else "open"
    def run(self, mode):
        """The reply the parent reads: `code|closed`, `timeout|<step>|closed`, `error|<number>|<text>|closed`, `close|closed`."""
        outcome = "close"
        try:
            if mode != "close":
                outcome = self.switch()
        except AXOutOfTime as e:
            outcome = "timeout|%s" % e.step
        except AXError as e:
            outcome = "error|%s|%s" % (e.number, e)
        except Exception as e:
            outcome = "error|0|%s" % (str(e).replace("|", "/").replace("\n", " ") or e.__class__.__name__)
        closed = "unknown"
        try:
            closed = self.close_menu()
        except Exception:
            pass
        self.end()
        return "%s|%s" % (outcome, closed)


def progress_steps(output):
    """Reads the `running`/`step` lines of a native run (the whole output, or what a killed run wrote): ([(name, seconds)], the step
    that was running when it stopped, or None)."""
    if isinstance(output, bytes):
        output = output.decode("utf-8", "replace")
    steps, running = [], None
    for line in (output or "").splitlines():
        words = line.split()
        if len(words) == 2 and words[0] == "running":
            running = words[1]
        elif len(words) == 3 and words[0] == "step":
            try:
                steps.append((words[1], float(words[2])))
            except ValueError:
                continue
            if running == words[1]:
                running = None
    return steps, running


def own_input_at(output):
    """When a screen run made its last own click or wheel turn (its `own_input` line, unix seconds); None when it made none."""
    for line in reversed((output or "").splitlines()):
        words = line.split()
        if len(words) == 2 and words[0] == "own_input":
            try:
                return float(words[1])
            except ValueError:
                return None
    return None


def format_steps(steps):
    return ", ".join("%s %.1f s" % (name, seconds) for name, seconds in steps)


def playback_pid():
    out = subprocess.run(["/usr/bin/pgrep", "-x", str(remote_opt("process_name"))], capture_output=True, text=True, timeout=3).stdout.split()
    return int(out[0]) if out and out[0].isdigit() else None


def ax_switch(mode, budget):
    """`playback_library.py ax-switch MODE BUDGET`: one native run, replies on stdout (the last line is the reply)."""
    def say(line):
        print(line, flush=True)
    pid = playback_pid()
    if pid is None:
        say("playback_not_running|closed")
        return 0
    try:
        api = AXNative(pid)
    except OSError as e:
        say("ax_unavailable|%s" % e)
        return 0
    port = int(remote_opt("remote_port"))

    def port_open():
        try:
            with socket.create_connection(("127.0.0.1", port), timeout=1.0):
                return True
        except OSError:
            return False
    try:
        run = AXSwitcher(api, port_open, emit=say, hamburger_names=remote_opt("remote_hamburger_names"),
                         close_names=remote_opt("remote_close_names"), budget=budget,
                         recipe=remote_opt("remote_point_recipe"))
        say(run.run(mode))
    finally:
        api.close()
    return 0


class RemoteSwitch:
    """Keeps Playback's Allow Remote Connections on. `ensure_remote_on()` does nothing unless every precondition holds, runs one
    attempt at a time, and records the state that /health reports. The clock is injectable so the rate limits can be tested."""

    def __init__(self, clock=None):
        self.clock = clock or time.time
        self.flight = threading.Lock()          # one attempt at a time
        self.guard = threading.Lock()           # the fields below
        self.state, self.message_key, self.detail = None, None, None
        self.last_attempt = None                # unix seconds of the last attempt (started the script)
        self.failures = 0                       # failed attempts in a row
        self.blocked_until = 0.0
        self.permission_wait_until = 0.0
        self.last_kick = float("-inf")
        self.step_name = None                   # the step a timed-out run was in
        self.last_seconds = None                # how long the last attempt took
        self.native_missing = False             # the native calls could not load: System Events from now on

    # -- what the Mac says
    def listening(self):
        """True: port answers. False: refused. None: could not tell."""
        try:
            with socket.create_connection(("127.0.0.1", int(remote_opt("remote_port"))), timeout=1.0):
                return True
        except ConnectionRefusedError:
            return False
        except (OSError, ValueError, OverflowError):
            return None

    def playback_running(self):
        try:
            return subprocess.run(["/usr/bin/pgrep", "-x", CFG.get("process_name", DEFAULTS["process_name"])], capture_output=True, timeout=3).returncode == 0
        except Exception:
            return None

    def idle_seconds(self):
        """Seconds since the last keyboard or mouse input (IOHIDSystem's HIDIdleTime is in nanoseconds), None when unknown."""
        try:
            out = subprocess.run(["/usr/sbin/ioreg", "-c", "IOHIDSystem"], capture_output=True, text=True, timeout=5).stdout
        except Exception:
            return None
        values = [int(v) for v in re.findall(r'"HIDIdleTime"\s*=\s*(\d+)', out)]
        return min(values) / 1e9 if values else None

    def run_script(self, mode, timeout):
        """One run of the switch (or of the menu-closing step). The native walk first; the System Events script only where the
        native calls cannot load."""
        if remote_opt("remote_native") and not self.native_missing:
            done = self.run_native(mode, timeout)
            lines = (done.stdout or "").strip().splitlines()
            if not (lines and lines[-1].startswith("ax_unavailable")):
                return done
            self.native_missing = True
            log.warning("remote switch: the accessibility calls cannot be used here (%s); using System Events", lines[-1].partition("|")[2])
        return self.run_applescript(mode, timeout)

    def run_native(self, mode, timeout):
        """The walk in a short-lived child process, started like osascript is (so macOS attributes it the same way)."""
        args = [sys.executable or "/usr/bin/python3", "-u", os.path.abspath(__file__), "ax-switch", mode, str(max(5, timeout - 4))]
        return subprocess.run(args, capture_output=True, text=True, timeout=timeout)

    def run_applescript(self, mode, timeout):
        """One run of the bundled script. Everything variable travels as an argument, never inside the script text."""
        recipe = remote_opt("remote_point_recipe")
        recipe_text = ""
        try:
            if recipe:
                values = list(recipe["screen"]) + list(recipe["hamburger"]) + list(recipe["close"])
                recipe_text = ",".join(str(int(v)) for v in values)
        except Exception:
            recipe_text = ""
        args = [remote_opt("osascript"), "-e", REMOTE_SCRIPT, str(remote_opt("process_name")), mode,
                "\n".join(str(n) for n in remote_opt("remote_hamburger_names")), "\n".join(str(n) for n in remote_opt("remote_close_names")),
                "Playback Remote", "Allow Remote Connections", recipe_text, str(int(remote_opt("remote_port"))), str(int(max(5, timeout - 4)))]
        return subprocess.run(args, capture_output=True, text=True, timeout=timeout)

    # -- state
    def _set(self, state, key=None, detail=None, note=None):
        with self.guard:
            key = key if key is not None else state
            changed = (state, key) != (self.state, self.message_key)
            self.state, self.message_key, self.detail = state, key, detail
        if changed:
            if note:
                log.info("remote switch: %s (%s)", state, note)
            else:
                log.info("remote switch: %s", state if key == state else "%s (%s)" % (state, key))
        return state

    def _permission_missing(self):
        """True only when macOS itself says this process is not trusted (None, no answer, is not a refusal). Cheap: no script, no prompt."""
        return PERMISSION.trusted() is False

    def _needs_permission(self):
        """Not allowed: wait for the person (the button or System Settings). Not a failure, no backoff, one log line per change."""
        return self._set("needs_permission", note="Accessibility not granted for Playback Library")

    def _fail(self, key, hard=False, step=None):
        now = self.clock()
        with self.guard:
            self.step_name = step
            self.failures += 1
            blocked = hard or self.failures >= int(remote_opt("remote_max_failures"))
            if blocked:
                self.blocked_until = now + float(remote_opt("remote_backoff_s"))
        return self._set("failed", key, "blocked" if blocked else None)

    def status(self, running=None):
        """What /health says: {"listening", "auto", "state", "message", "last_attempt_utc", "permission", "last_attempt_seconds"}."""
        listening = self.listening()
        auto = bool(remote_opt("auto_remote"))
        with self.guard:
            state, key, detail, last = self.state, self.message_key, self.detail, self.last_attempt
            blocked_until, step, seconds = self.blocked_until, self.step_name, self.last_seconds
        minutes = int(round(float(remote_opt("remote_backoff_s")) / 60))
        if listening is True:
            state, key = "on", "on"
        elif running is False:
            state, key = "playback_not_running", "playback_not_running"
        elif not auto:
            state, key = "off", "auto_off"
        elif state in (None, "on"):
            state, key = "off", "off"
        permission = PERMISSION.state()
        if state == "needs_permission" and permission == "granted":
            state, key = "off", "off"                   # the person said yes: the next request switches it on
        message = REMOTE_MESSAGES.get(key) if state != "on" else None
        if message and key == "timeout":
            message = message % (step or "unknown")
        if state == "failed" and message and detail == "blocked":
            message += " It stops trying for %d minutes." % minutes
        return {"listening": listening, "auto": auto, "state": state, "message": message,
                "last_attempt_utc": iso_utc(last) if last is not None else None, "permission": permission,
                "last_attempt_seconds": round(seconds, 1) if seconds is not None else None}

    # -- the work
    def kick(self):
        """Called after an authenticated request was answered: look at Remote Connections in the background, never more than
        one at a time and not more often than every 2 seconds."""
        if not remote_opt("auto_remote"):
            return
        now = self.clock()
        with self.guard:
            if now - self.last_kick < 2.0:
                return
            self.last_kick = now
        if self.flight.locked():
            return
        threading.Thread(target=self.ensure_remote_on, name="remote-switch", daemon=True).start()

    def ensure_remote_on(self):
        """Switch Remote Connections on when it is off. Returns the state it ended in, or None when it did nothing."""
        if not remote_opt("auto_remote"):
            return None
        if not self.flight.acquire(False):
            return None                                     # another attempt is running
        try:
            return self._ensure()
        except Exception:
            log.exception("remote switch")
            return self._fail("error")
        finally:
            self.flight.release()

    def _ensure(self):
        now = self.clock()
        listening = self.listening()
        if listening is True:
            with self.guard:
                self.failures, self.blocked_until, self.permission_wait_until = 0, 0.0, 0.0
            return self._set("on")
        if listening is None:
            return None
        if self._permission_missing():
            return self._needs_permission()                 # no script, no failure, no backoff: the next check is this cheap one again
        if self.state == "needs_permission" and now < self.permission_wait_until and PERMISSION.trusted() is True:
            with self.guard:
                self.permission_wait_until = 0.0    # the person has just allowed it: no need to wait out the 10 minutes
        if now < self.blocked_until or now < self.permission_wait_until:
            return None
        running = self.playback_running()
        if running is False:
            return self._set("playback_not_running")
        if running is None:
            return None
        if self.last_attempt is not None and now - self.last_attempt < float(remote_opt("remote_min_interval_s")):
            return None
        idle = self.idle_seconds()
        if idle is None or idle < float(remote_opt("remote_idle_s")):
            return self._set("user_busy", "idle")
        with self.guard:
            self.last_attempt = now
        self._set("switching")
        return self._attempt(now)

    def _attempt(self, now):
        began = self.clock()
        try:
            return self._attempt_run(now)
        finally:
            with self.guard:
                self.last_seconds = max(0.0, self.clock() - began)

    def _timed_out(self, step, limit):
        log.warning("remote switch: ran out of time in step %s (limit %d s)", step or "unknown", int(limit))
        if self._permission_missing():
            return self._needs_permission()                 # without the permission the script just waits: that is "not allowed", not "too slow"
        return None

    def _attempt_run(self, now):
        timeout = float(remote_opt("remote_script_timeout_s"))
        try:
            done = self.run_script("switch", timeout)
        except subprocess.TimeoutExpired as stopped:
            steps, running = progress_steps(stopped.stdout if stopped.stdout is not None else stopped.output)
            if steps:
                log.info("remote switch steps: %s", format_steps(steps))
            refused = self._timed_out(running, timeout)
            if refused:
                return refused
            self._close_again()
            return self._fail("timeout", step=running)
        except OSError:
            return self._fail("no_osascript", hard=True)
        steps, _ = progress_steps(done.stdout)
        if steps:
            log.info("remote switch steps: %s", format_steps(steps))
        lines = (done.stdout or "").strip().splitlines()
        reply = lines[-1].strip() if lines else ""
        parts = reply.split("|")
        code = parts[0]
        closed = parts[-1] if len(parts) > 1 else ""
        evidence = ((reply if code == "error" else "") + " " + (done.stderr or "")).lower() if (done.returncode != 0 or code == "error") else ""
        if any(marker in evidence for marker in REMOTE_NEEDS_PERMISSION):
            with self.guard:
                self.permission_wait_until = now + float(remote_opt("remote_permission_wait_s"))
            return self._set("needs_permission")
        if closed == "open" and not self._close_again():
            return self._fail("menu_open")
        if code == "timeout":                               # the native run stopped itself at its own budget, with the menu closed
            step = parts[1] if len(parts) > 2 else None
            refused = self._timed_out(step, timeout)
            return refused or self._fail("timeout", step=step)
        if code in ("switched", "already_on", "ui_on"):
            if self.listening() is True:
                with self.guard:
                    self.failures = 0
                return self._set("on")
            return self._fail("not_listening")
        if code == "edit_mode":
            return self._set("user_busy", "edit_mode")
        if code == "dialog_open":
            return self._set("user_busy", "dialog_open")
        if code == "playback_not_running":
            return self._set("playback_not_running")
        if code in ("no_window", "no_hamburger", "no_remote_row", "no_checkbox", "not_listening"):
            return self._fail(code)
        if done.returncode != 0 or code == "error" or not reply:
            log.warning("remote switch: osascript answered with an error (exit %s)", done.returncode)
        return self._fail("error")

    def _close_again(self):
        """After a stopped or unfinished run: one more short run of the same script that only closes the menu. True when it
        reports the menu closed."""
        try:
            done = self.run_script("close", 10.0)
        except Exception:
            log.warning("remote switch: could not run the menu-closing step")
            return False
        return (done.stdout or "").strip().endswith("closed")


# ---------------------------------------------------------------- permission: ask macOS for the Accessibility permission
# Switching Remote Connections on drives Playback's window through System Events, which macOS allows only after the person says
# yes. macOS shows its "Allow" window only when the process that needs it ASKS, so this block asks, the documented way:
# AXIsProcessTrustedWithOptions with the "prompt" option, plus one harmless Apple event to System Events so the Automation question
# ("Playback Library wants to control System Events") appears as well. It never grants anything, and nothing here runs by itself:
# it asks only when the installer or POST /permission/request says so (no prompt storms).
AX_FRAMEWORK = "/System/Library/Frameworks/ApplicationServices.framework/ApplicationServices"
CF_FRAMEWORK = "/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation"
ACCESSIBILITY_PANE = "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
SYSTEM_EVENTS_PROBE = 'tell application "System Events" to count processes'      # constant text: nothing is built into it
PERMISSION_MIN_INTERVAL_S = 60.0         # one ask in this time
PERMISSION_ASKED_S = 600.0               # /health says "asked" for this long after an ask
PERMISSION_EVENT_WAIT_S = 120.0          # how long the Apple event may wait for the person's answer
TRUST_TTL_S = 5.0                        # a reading of the permission is reused this long (every /health asks)
TRUST_CHILD_TIMEOUT_S = 5.0
TRUST_CHILD = ("import ctypes, sys\nf = ctypes.CDLL(%r).AXIsProcessTrusted\nf.restype, f.argtypes = ctypes.c_bool, []\n"
               "sys.stdout.write('1' if f() else '0')\n" % AX_FRAMEWORK)       # AXIsProcessTrusted only: it never shows a window
PERMISSION_STATES = ("granted", "not_granted", "asked", "unknown")
PERMISSION_MESSAGES = {
    "granted": "Playback Library is allowed to control this Mac.",
    "window": "A macOS window should be asking to allow Playback Library. Click Allow.",
    "pane": "System Settings was opened: switch on Playback Library under Privacy & Security > Accessibility.",
    "rate": "macOS was asked a moment ago. Look for its window and click Allow.",
}


class AccessibilityAPI:
    """The two macOS calls, through ctypes (no dependency). `trusted()` is True/False, or None when this is not a Mac or the call
    cannot be made. `ask()` makes macOS show its window (it returns at once; the window stays until the person answers)."""

    def __init__(self, loader=None, runner=None, clock=None):
        self.load = loader or ctypes.CDLL
        self.runner = runner or self._run               # runner(args, timeout) -> CompletedProcess; a fake in the tests
        self.clock = clock or time.time
        self.lock = threading.Lock()
        self.cached = None                              # (when, answer)

    @staticmethod
    def _run(args, timeout):
        return subprocess.run(args, capture_output=True, text=True, timeout=timeout)

    def forget(self):
        with self.lock:
            self.cached = None

    def _in_process(self):
        """This process's own reading. macOS keeps the answer it gave a long-running process (the helper kept saying \"not granted\" for
        days after the person had allowed it), so this is only what is used when no child could answer."""
        try:
            fn = self.load(AX_FRAMEWORK).AXIsProcessTrusted
            fn.restype, fn.argtypes = ctypes.c_bool, []
            return bool(fn())
        except Exception:
            return None

    def _child(self):
        """The reading of a short-lived child process started like osascript is: always current, asks nothing (no prompt)."""
        try:
            done = self.runner([sys.executable or "/usr/bin/python3", "-c", TRUST_CHILD], TRUST_CHILD_TIMEOUT_S)
        except Exception:
            return None
        answer = (done.stdout or "").strip()
        return True if answer == "1" else False if answer == "0" else None

    def trusted(self):
        if self.load is ctypes.CDLL and sys.platform != "darwin":
            return None
        with self.lock:                                 # one reading at a time; the others use its answer
            now = self.clock()
            if self.cached is not None and 0 <= now - self.cached[0] < TRUST_TTL_S:
                return self.cached[1]
            answer = self._child()
            if answer is None:
                answer = self._in_process()
            self.cached = (now, answer)
            return answer

    def ask(self):
        """AXIsProcessTrustedWithOptions({kAXTrustedCheckOptionPrompt: True}). Returns the trust it reports; raises when the call cannot be made."""
        if sys.platform != "darwin":
            raise OSError("not macOS")
        ax, cf = self.load(AX_FRAMEWORK), self.load(CF_FRAMEWORK)
        key = ctypes.c_void_p.in_dll(ax, "kAXTrustedCheckOptionPrompt")
        yes = ctypes.c_void_p.in_dll(cf, "kCFBooleanTrue")
        cf.CFDictionaryCreate.restype = ctypes.c_void_p
        cf.CFDictionaryCreate.argtypes = [ctypes.c_void_p, ctypes.POINTER(ctypes.c_void_p), ctypes.POINTER(ctypes.c_void_p), ctypes.c_long,
                                          ctypes.c_void_p, ctypes.c_void_p]
        cf.CFRelease.argtypes = [ctypes.c_void_p]
        keys, values = (ctypes.c_void_p * 1)(key.value), (ctypes.c_void_p * 1)(yes.value)
        options = cf.CFDictionaryCreate(None, keys, values, 1, ctypes.addressof(ctypes.c_char.in_dll(cf, "kCFTypeDictionaryKeyCallBacks")),
                                        ctypes.addressof(ctypes.c_char.in_dll(cf, "kCFTypeDictionaryValueCallBacks")))
        if not options:
            raise OSError("could not build the options")
        try:
            ax.AXIsProcessTrustedWithOptions.restype, ax.AXIsProcessTrustedWithOptions.argtypes = ctypes.c_bool, [ctypes.c_void_p]
            return bool(ax.AXIsProcessTrustedWithOptions(options))
        finally:
            cf.CFRelease(options)


class Permission:
    """What the agent knows about the Accessibility permission, and the one way it asks for it (`request`). The clock is injectable."""

    def __init__(self, clock=None, api=None):
        self.clock = clock or time.time
        self.api = api or AccessibilityAPI()
        self.guard = threading.Lock()
        self.last_request = None         # unix seconds of the last ask that was made
        self.event_thread = None

    def trusted(self):
        return self.api.trusted()

    def state(self):
        """granted | not_granted | asked | unknown"""
        trusted = self.api.trusted()
        if trusted is True:
            return "granted"
        with self.guard:
            last = self.last_request
        if last is not None and 0 <= self.clock() - last < PERMISSION_ASKED_S:
            return "asked"
        return "not_granted" if trusted is False else "unknown"

    def _event(self):
        """The harmless Apple event that makes macOS ask whether Playback Library may control System Events. It waits for the person
        in a background thread, so the answer to the request never waits for it."""
        def run():
            try:
                subprocess.run([str(remote_opt("osascript")), "-e", SYSTEM_EVENTS_PROBE], capture_output=True, timeout=PERMISSION_EVENT_WAIT_S)
            except Exception:
                log.info("permission: the System Events question could not be asked")
        self.event_thread = threading.Thread(target=run, name="permission-event", daemon=True)
        self.event_thread.start()

    def open_pane(self):
        """Opens System Settings at the Accessibility pane. True when it was opened."""
        try:
            return subprocess.run([str(remote_opt("open")), ACCESSIBILITY_PANE], capture_output=True, timeout=10).returncode == 0
        except Exception:
            return False

    def _answer(self, state, asked, pane, message, code=200, retry=None):
        body = {"permission": state, "asked": asked, "pane_opened": pane, "message": message}
        if retry is not None:
            body["retry_after_s"] = int(retry)
        return code, body

    def request(self):
        """Ask macOS now. Returns (http status, body). Nothing to ask when the permission is already there (200, asked false); a second
        ask inside 60 seconds is refused (429). The macOS window comes from this process, so it names the app that runs the agent
        (Playback Library); when that cannot be the case (not started through the launcher app, the call failed) or the person already
        saw the window in the last 10 minutes and it did not help, the Accessibility pane of System Settings is opened instead."""
        getattr(self.api, "forget", lambda: None)()      # the person is asking now: read the permission afresh
        if self.api.trusted() is True:
            return self._answer("granted", False, False, PERMISSION_MESSAGES["granted"])
        now = self.clock()
        with self.guard:
            if self.last_request is not None and 0 <= now - self.last_request < PERMISSION_MIN_INTERVAL_S:
                return self._answer("asked", False, False, PERMISSION_MESSAGES["rate"], 429, PERMISSION_MIN_INTERVAL_S - (now - self.last_request) + 1)
            repeat = self.last_request is not None and 0 <= now - self.last_request < PERMISSION_ASKED_S
            self.last_request = now
        asked = False
        try:
            self.api.ask()
            asked = True
        except Exception:
            log.warning("permission: macOS could not be asked for the window")
        self._event()
        launcher = os.environ.get("PLAYBACK_LIBRARY_LAUNCHER") == "1"
        pane = False
        if not (asked and launcher) or repeat:
            pane = self.open_pane()
        log.info("permission: asked (window %s, pane %s)", "yes" if asked else "no", "opened" if pane else "no")
        state = self.state()
        answer = self._answer(state, asked, pane, PERMISSION_MESSAGES["pane" if pane else "window"], 200, PERMISSION_MIN_INTERVAL_S)
        if state == "unknown":
            answer[1]["permission"] = "asked"           # we did ask, even where macOS cannot tell us the result
        return answer


PERMISSION = Permission()


REMOTE = RemoteSwitch()


# ---------------------------------------------------------------- lyrics_bus (0.6.0): one song's Lyrics Bus template, on Playback's own screen
# Playback keeps a song's Lyrics Bus choice as ZSONG.ZLYRICCUETYPEID (-1 User Cues, 0 ProPresenter 1 Line Template; the 2 and 4 Line ids are
# presumed 1 and 2, not measured). The cue events themselves are made by Playback, from data it fetches from MultiTracks, only when the
# template is picked on its screen: so this NEVER writes Playback's database or any Playback file (Playback holds the database open, and
# a changed column without the events would be a lie). It does what a person does: Edit on, the song's card, the Lyrics Bus row under MIDI
# Out, the template, Update, Edit off. Everything the accessibility tree names is pressed with AXPress; the one thing it does not name, the
# card, gets ONE synthesized click at its centre, and only after macOS says that point belongs to Playback. It never presses Play, Stop,
# Fade, a seek control, "Submit Request", or anything else. Every run ends with the screen put back (Cancel, Edit off).
# With a setlist longer than the window, the card must be visible and its song name confirmed. Never scroll the setlist or guess where to click.
# The song's settings and the templates are lists, and Playback only tells about the rows that are in view: on opening, a song's settings end
# at Duration, and MIDI Out comes one and a half pages further down. So that one list is scrolled, step by step (`reveal`).
LB_EDIT, LB_SETLIST, LB_ADD_CELL = "TransportEditButton", "SetlistCollectionView", "SetlistAddSongCell"
LB_LYRICS_BUTTON, LB_ROW, LB_BACK, LB_DONE = "SongMenuItemLyricCuesPackSelectionTableViewCell", "SongMenuSongDetailsLyricCuesTableViewCell", "BackButton", "SongMenuItemDetailsNavigationItemDone"
LB_LIST, LB_PICKER_LIST = "SongMenuItemDetailsTableView", "SongMenuSongDetailsLyricCuesTableView"
LB_SCROLL_STEPS, LB_SCROLL_S = 24, 15.0         # at most this many steps and seconds to bring one row into view
LB_SCROLL_WAIT_S = 0.8                          # how long a list gets to start moving after one step
LB_LIST_GAP = 150.0                             # more empty room than this under the last row in view: the list ends there
LB_OWN_INPUT_S = 1.0                            # reading the idle time takes a moment: input this soon after our own click is that click
# The ways to scroll, the gentlest first: a page action of the list, the same on its last row, "show yourself" on its last row, the wheel.
LB_SCROLL_WAYS = ("page", "row_page", "show", "wheel")
LB_ROLE_POPOVER, LB_ROLE_HEADING, LB_ROLE_GROUP = "AXPopover", "AXHeading", "AXGroup"
LB_USER_CUES = "User Cues"
LB_TEMPLATES = {1: "ProPresenter 1 Line Template", 2: "ProPresenter 2 Line Template", 4: "ProPresenter 4 Line Template"}
LB_TYPE_IDS = {1: 0, 2: 1, 4: 2}                # ZLYRICCUETYPEID per template; only 0 is measured
LB_USER_CUES_ID = -1
LB_MIN_STOPPED_S = 30.0                         # StagePilot says Playback has been stopped at least this long
LB_PER_SONG_S = 600.0                           # at most one run per song in this time
LB_UI_BUDGET_S = 45.0                           # the screen part ends itself by then (and has 8 s more to put the screen back) ...
LB_HARD_S = 60.0                                # ... and is killed at this, after which a short run puts the screen back
LB_RESTORE_S = 10.0
LB_WAIT_S = 30.0                                # after Update: how long the cue events are waited for
LB_MAX_BODY = 4096
LB_MESSAGES = {
    "off": "Setting the Lyrics Bus from StagePilot is turned off in this helper's settings.",
    "playback_not_stopped": "StagePilot has not seen Playback stopped for 30 seconds, so the Lyrics Bus is left alone.",
    "busy": "The Library Link is already changing a Lyrics Bus template.",
    "recent": "This song's Lyrics Bus was tried less than 10 minutes ago, so it is left alone for now.",
    "playback_not_running": "Playback is not running on this Mac.",
    "needs_permission": "Click Allow in the macOS window, or open System Settings > Privacy & Security > Accessibility and switch on Playback Library.",
    "user_busy": "Someone is using this Mac (no keyboard or mouse activity for 60 seconds is needed), so the Library Link does not touch Playback.",
    "song_not_found": "Playback's open setlist does not have this song at that place.",
    "not_user_cues": "This song's Lyrics Bus is not User Cues, or it already has cues: nothing was changed.",
    "own_cues": "This song is on User Cues and has cues of its own, which a person made: nothing was changed.",
    "already_set": "This song already has that template in Playback: nothing was changed.",
    "same_title": "Two songs of this setlist have the same name, and Playback's cards cannot be told apart: choose the template by hand in Playback.",
    "no_window": "Playback has no open window.",
    "not_setlist": "Playback is not showing its setlist window.",
    "popover_open": "A settings window is open in Playback, so the Library Link leaves it alone.",
    "dialog_open": "A window or dialog is open in Playback, so the Library Link leaves it alone.",
    "edit_mode": "Playback is in Edit mode, so the Library Link leaves it alone.",
    "no_edit_button": "The Library Link did not find a usable Edit button in Playback.",
    "no_card": "This song’s card is not visible in Playback. Choose its template by hand in Playback.",
    "not_frontmost": "Playback could not be brought to the front.",
    "covered": "Something covers the song's card on the screen (a notification?), so it was not clicked.",
    "wrong_song": "The window that opened is not for this song: nothing was changed.",
    "not_user_cues_on_screen": "Playback shows a different Lyrics Bus choice than the Library Link read: nothing was changed.",
    "no_lyrics_bus_row": "The Library Link did not find the Lyrics Bus row in the song's settings.",
    "no_templates_offered": "Playback offers no ProPresenter template for this song (MultiTracks has not made cues for it): nothing was changed.",
    "no_edit_on": "Playback did not go into Edit mode.",
    "no_popover": "The song's settings did not open.",
    "no_picker": "The list of Lyrics Bus choices did not open.",
    "no_template_row": "The template row was not found in Playback's list.",
    "template_not_chosen": "Playback did not show the chosen template: nothing was saved.",
    "no_update": "The Update button was not found or did not work.",
    "timeout": "Playback's window answered too slowly: the screen was put back.",
    "cues_not_created": "Update was pressed but Playback did not make the cue events in time.",
    "ax_unavailable": "The accessibility calls cannot be used on this Mac.",
    "error": "The Library Link could not set the Lyrics Bus in Playback; the screen was put back.",
}
# What the screen part says when it stopped with nothing changed in Playback, and how that is answered.
LB_REFUSED = ("no_window", "not_setlist", "popover_open", "dialog_open", "edit_mode", "no_edit_button", "no_card", "not_frontmost", "covered",
              "wrong_song", "not_user_cues_on_screen", "no_lyrics_bus_row", "no_edit_on", "playback_not_running", "already_set")


class AXLyricsBus:
    """The screen part of setting a Lyrics Bus template, through an accessibility API (`api`: AXNative, or a fake in the tests).
    `run(mode, title, position, lines)` answers `<code>|<screen>`: the code is `updated` (Update was pressed), one of the refusal codes of
    LB_REFUSED, `no_templates_offered`, or a failure (`no_popover`, `no_picker`, `no_template_row`, `template_not_chosen`, `no_update`,
    `timeout|<step>`, `error|...`); the screen is `restored` (no popover open, Edit off if this run turned it on), `edit_left_on`,
    `popover_left_open` or `unknown`. It always tries to put the screen back, by Cancel and Edit, on every way out. `restore` mode does only
    that. One tree walk per step; the walk is reused until something was pressed."""

    def __init__(self, api, clock=None, sleep=None, emit=None, budget=LB_UI_BUDGET_S, extra=8.0):
        self.api = api
        self.clock, self.sleep = clock or time.monotonic, sleep or time.sleep
        self.emit = emit or (lambda line: None)
        self.started = self.clock()
        self.deadline = self.started + budget
        self.limit, self.extra = self.deadline, extra
        self.step, self.step_started, self.steps = None, None, []
        self.cached = None
        self.edit_on = False                  # this run turned Edit on
        self.opened = False                   # this run clicked a card, so the settings window (if one is open) is its own
        self.updated = False                  # this run pressed Update

    # -- steps and time
    def begin(self, name):
        self.end()
        self.step, self.step_started = name, self.clock()
        self.emit("running %s" % name)

    def end(self):
        if self.step is not None:
            seconds = max(0.0, self.clock() - self.step_started)
            self.steps.append((self.step, seconds))
            self.emit("step %s %.2f" % (self.step, seconds))
        self.step = None

    def tick(self):
        if self.clock() > self.limit:
            raise AXOutOfTime(self.step or "start")

    def pause(self, seconds):
        self.tick()
        self.sleep(seconds)

    # -- the tree: (element, role, identifier, depth, parent index) for everything, names read later
    def walk(self):
        if self.cached is not None:
            return self.cached
        windows = self.api.windows()
        nodes, kids, dialog = [], {}, False
        queue = []
        for window in windows:
            if self.api.subrole(window) in ("AXDialog", "AXSystemDialog"):
                dialog = True
            nodes.append([window, "AXWindow", self.api.identifier(window) or "", 0, -1])
            queue.append(len(nodes) - 1)
        while queue:
            at = queue.pop(0)
            self.tick()
            for child in self.api.children(nodes[at][0]):
                self.tick()
                role = self.api.role(child)
                if role == AX_ROLE_SHEET:
                    dialog = True
                nodes.append([child, role, self.api.identifier(child) or "", nodes[at][3] + 1, at])
                kids.setdefault(at, []).append(len(nodes) - 1)
                if len(nodes) >= AX_MAX_NODES:
                    queue = []
                    break
                queue.append(len(nodes) - 1)
        self.cached = {"windows": windows, "nodes": nodes, "kids": kids, "dialog": dialog, "names": {}}
        return self.cached

    def changed(self):
        self.cached = None

    def labels(self, walk, at):
        if at not in walk["names"]:
            walk["names"][at] = self.api.labels(walk["nodes"][at][0])
        return walk["names"][at]

    def find(self, walk, role=None, ident=None, label=None, under=None):
        """Indexes of the nodes that match: role, identifier and (one of title, description, value) all as given, inside `under`."""
        out = []
        for at, (element, node_role, node_ident, _depth, _parent) in enumerate(walk["nodes"]):
            if (role and node_role != role) or (ident and node_ident != ident):
                continue
            if under is not None and not self.inside(walk, at, under):
                continue
            if label is not None and label not in self.labels(walk, at):
                continue
            out.append(at)
        return out

    def inside(self, walk, at, root):
        while at != -1:
            if at == root:
                return True
            at = walk["nodes"][at][4]
        return False

    def first(self, walk, **kw):
        found = self.find(walk, **kw)
        return found[0] if found else None

    def element(self, walk, at):
        return walk["nodes"][at][0]

    def press(self, walk, at, click_when_refused=True):
        """AXPress; a node that refuses it (a cell is not a button) is clicked at its middle, which is a click on the element itself."""
        self.changed()
        element = self.element(walk, at)
        if self.api.press(element):
            return True
        return bool(click_when_refused and self.api.click(element))

    def wait(self, look, seconds, every=0.25):
        until = self.clock() + seconds
        while True:
            found = look(self.walk())
            if found:
                return found
            if self.clock() > until:
                return None
            self.changed()
            self.pause(every)

    # -- what the screen shows
    def popover(self, walk):
        return self.first(walk, role=LB_ROLE_POPOVER)

    def edit_is_on(self, walk):
        if self.first(walk, role=LB_ROLE_GROUP, ident=LB_ADD_CELL) is not None:
            return True
        return any(label.endswith("(Setlist / Song Map)") for at in self.find(walk, role=AX_ROLE_TEXT) for label in self.labels(walk, at))

    def edit_button(self, walk):
        return self.first(walk, role=AX_ROLE_BUTTON, ident=LB_EDIT)

    def cards(self, walk):
        """The setlist's cards in order, left to right: (x, y, width, height) of each. They are bare static texts (`Selected`/`NotSelected`)."""
        group = self.first(walk, ident=LB_SETLIST)
        if group is None:
            return []
        out = []
        for at in self.find(walk, role=AX_ROLE_TEXT, under=group):
            if (self.api.value(self.element(walk, at)) or "") in ("Selected", "NotSelected"):
                box = self.api.frame(self.element(walk, at))
                if box:
                    out.append(box)
        return sorted(out)

    def popover_title(self, walk, pop):
        """The song's name in the settings window: the heading beside the Done/Update button."""
        done = self.first(walk, role=AX_ROLE_BUTTON, ident=LB_DONE, under=pop)
        scope = walk["nodes"][done][4] if done is not None else pop
        heading = self.first(walk, role=LB_ROLE_HEADING, under=scope) if done is not None else None
        if heading is None:
            heading = self.first(walk, role=LB_ROLE_HEADING, under=pop)
        if heading is None:
            return None
        labels = self.labels(walk, heading)
        return labels[0] if labels else None

    @staticmethod
    def same_title(a, b):
        fold = lambda t: " ".join((t or "").split()).casefold()      # noqa: E731
        return bool(fold(a)) and fold(a) == fold(b)

    def titled(self, title, seconds=2.0):
        """Waits until the settings window names this song. The name comes a moment after the page (0.3 s measured); until then the first
        heading is a part of the settings ("Duration"). False when the window never names it: it is another song's."""
        return self.wait(lambda w: True if self.same_title(self.popover_title(w, self.popover(w)) if self.popover(w) is not None else None,
                                                           title) else None, seconds) is not None

    def lyrics_value(self, walk, pop):
        """(button, what it says Lyrics Bus is): the button reads `Lyrics Bus, <choice>`."""
        button = self.first(walk, role=AX_ROLE_BUTTON, ident=LB_LYRICS_BUTTON, under=pop)
        if button is None:
            return None, None
        for label in self.labels(walk, button):
            if label.startswith("Lyrics Bus, "):
                return button, label[len("Lyrics Bus, "):]
        return button, None

    # -- bringing a row into view: rows outside the view are not in the tree at all
    def bus_button(self, walk):
        pop = self.popover(walk)
        return None if pop is None else self.first(walk, role=AX_ROLE_BUTTON, ident=LB_LYRICS_BUTTON, under=pop)

    def settings_page(self, walk):
        """The Done/Update button: the song's settings are showing (not the list of templates)."""
        pop = self.popover(walk)
        return None if pop is None else self.first(walk, role=AX_ROLE_BUTTON, ident=LB_DONE, under=pop)

    def list_view(self, walk, ident):
        """(index, (x, y, width, height) of the part one can see) of the list `ident` in the open window. The title bar lies over its top."""
        pop = self.popover(walk)
        at = self.first(walk, ident=ident, under=pop) if pop is not None else None
        box = self.api.frame(self.element(walk, at)) if at is not None else None
        if not box:
            return None, None
        x, y, w, h = box
        top = y
        for name in (LB_DONE, LB_BACK):
            bar = self.first(walk, role=AX_ROLE_BUTTON, ident=name, under=pop)
            frame = self.api.frame(self.element(walk, bar)) if bar is not None else None
            if frame and frame[1] + frame[3] < y + h / 2.0:
                top = max(top, frame[1] + frame[3])
        return at, (x, top, w, y + h - top)

    def list_rows(self, walk, at):
        """Everything in the list with its place: two of these differ when the list moved."""
        out = []
        for node in range(at + 1, len(walk["nodes"])):
            if self.inside(walk, node, at):
                frame = self.api.frame(self.element(walk, node))
                if frame:
                    out.append((node, walk["nodes"][node][1], tuple(self.labels(walk, node)), round(frame[1]), round(frame[1] + frame[3])))
        return out

    def row_in_view(self, walk, at, view):
        frame = self.api.frame(self.element(walk, at))
        return bool(frame) and view[1] <= frame[1] + frame[3] / 2.0 <= view[1] + view[3]

    def after_scroll(self, ident, before):
        """Waits until the list moved and came to rest; False when it did not move."""
        until = self.clock() + LB_SCROLL_WAIT_S
        places = lambda rows: [row[1:] for row in rows]                # noqa: E731
        last = places(before)
        while True:
            self.changed()
            self.pause(0.1)
            walk = self.walk()
            at, _view = self.list_view(walk, ident)
            if at is None:
                return True                                              # another page: the caller looks at what it is
            now = places(self.list_rows(walk, at))
            if now == last and (now != places(before) or self.clock() > until):
                return now != places(before)
            if self.clock() > until + 1.0:
                return True
            last = now

    def scroll(self, way, walk, at, ident, view, rows, row):
        """One step in one way: down the list, or towards `row` when that one is in the tree but not in view. True when the list moved."""
        api = self.api
        if way == "wheel":
            distance = view[3] * 0.6
            if row is not None:
                frame = api.frame(self.element(walk, row))
                distance = frame[1] + frame[3] / 2.0 - (view[1] + view[3] / 2.0) if frame else 0
            return self.wheel(ident, view, rows, distance)
        if way == "page":
            asked = api.perform(self.element(walk, at), "AXScrollDownByPage")
        else:
            target = self.element(walk, row if row is not None else max(rows, key=lambda r: (r[4], r[0]))[0])
            asked = api.perform(target, "AXScrollDownByPage" if way == "row_page" else "AXScrollToVisible")
        return asked and self.after_scroll(ident, rows)

    def wheel(self, ident, view, rows, distance):
        """One turn of the wheel: only while Playback is in front and the pointer is on the list. The pointer goes back to where it was, unless
        somebody moved it meanwhile."""
        api = self.api
        on_list = lambda p: p is not None and view[0] <= p[0] <= view[0] + view[2] and view[1] <= p[1] <= view[1] + view[3]      # noqa: E731
        old = api.pointer()
        if old is None or not api.frontmost():
            return False
        moved = False
        try:
            if not on_list(old):
                moved = True
                if not api.move_pointer(view[0] + view[2] / 2.0, view[1] + view[3] / 2.0):
                    return False
                self.pause(0.05)
            now = api.pointer()
            if not on_list(now) or api.pid_at(now[0], now[1]) != api.pid or not api.frontmost():
                return False
            return api.scroll_wheel(distance) and self.after_scroll(ident, rows)
        finally:
            if moved and on_list(api.pointer()):
                api.move_pointer(old[0], old[1])

    def reveal(self, look, ident, title=None):
        """Brings the row that `look(walk)` finds into view, inside the list `ident` only: (walk, its index or None, None or why to stop). A small
        number of steps and seconds; it ends when the list no longer moves, and when the window is not this song's any more."""
        self.wait(lambda w: look(w) is not None or self.list_view(w, ident)[0] is not None, 1.0)
        until, still, ways, took = self.clock() + LB_SCROLL_S, 0, list(LB_SCROLL_WAYS), {}
        scrolled = False
        for _ in range(LB_SCROLL_STEPS):
            walk = self.walk()
            row = look(walk)
            at, view = self.list_view(walk, ident)
            if at is None or self.clock() > until or (row is not None and self.row_in_view(walk, row, view)):
                break
            rows = self.list_rows(walk, at)
            if not rows or (row is None and view[1] + view[3] - max(r[4] for r in rows) > LB_LIST_GAP):
                break                                                    # nothing in it, or it ends inside the view
            if not scrolled:
                scrolled = True
                self.begin("scroll")
            way, order = None, ways if row is None else ["show", "wheel"]
            for index, each in enumerate(order):
                if self.scroll(each, walk, at, ident, view, rows, row):
                    way = each
                    if row is None:                                      # what stood still here does not work; "show" moves by a row at most, so
                        rest = order[index + 1:]                         # it is asked last
                        ways = rest + [each] if each == "show" else [each] + rest
                    break
                if self.clock() > until:
                    break
            walk = self.walk()
            pop = self.popover(walk)
            if pop is None or (title is not None and not self.same_title(self.popover_title(walk, pop), title)):
                return walk, None, "wrong_song"
            if way is not None:
                still, took[way] = 0, took.get(way, 0) + 1
            else:
                still += 1
                if row is not None or still == 2:                        # twice in all ways: one lost step is not the end of the list
                    break
        if scrolled:
            self.begin("scrolled_by_" + ("_".join("%s_%d" % item for item in took.items()) or "nothing"))      # for the log: which way works
        walk = self.walk()
        return walk, look(walk), None

    # -- the run
    def run(self, mode, title="", position=1, lines=1, current=LB_USER_CUES):
        outcome = "error"
        try:
            if mode == "restore":
                outcome = "restore"
                self.edit_on = self.opened = True                    # after a killed run: the Edit mode and the window that are open are that run's
            else:
                outcome = self.set_template(title, int(position), int(lines), current)
        except AXOutOfTime as e:
            outcome = "timeout|%s" % e.step
        except AXError as e:
            outcome = "error|%s|%s" % (e.number, str(e).replace("|", "/"))
        except Exception as e:
            outcome = "error|0|%s" % (str(e).replace("|", "/").replace("\n", " ") or e.__class__.__name__)
        if self.updated and not outcome.startswith("updated"):
            outcome = "updated"                                  # Update was pressed: what came after it cannot take it back
        screen = "unknown"
        try:
            screen = self.put_back()
        except Exception:
            pass
        self.end()
        return "%s|%s" % (outcome, screen)

    def set_template(self, title, position, lines, expected):
        wanted = LB_TEMPLATES[lines]
        api = self.api
        self.begin("check")
        walk = self.walk()
        if not walk["windows"]:
            return "no_window"
        if walk["dialog"]:
            return "dialog_open"
        if self.popover(walk) is not None:
            return "popover_open"
        if self.first(walk, ident=LB_SETLIST) is None:
            return "not_setlist"
        if self.edit_is_on(walk):
            return "edit_mode"
        edit = self.edit_button(walk)
        if edit is None or not api.enabled(self.element(walk, edit)):
            return "no_edit_button"
        if position < 1 or len(self.cards(walk)) < position:
            return "no_card"
        self.begin("front")
        if not api.frontmost():
            api.activate()
            self.pause(0.5)
            if not api.frontmost():
                return "not_frontmost"
            self.changed()
        self.begin("edit_on")
        walk = self.walk()
        if walk["dialog"] or self.popover(walk) is not None or self.edit_is_on(walk):
            return "dialog_open" if walk["dialog"] else "popover_open" if self.popover(walk) is not None else "edit_mode"
        if len(walk["windows"]) != 1 or self.first(walk, ident=LB_SETLIST) is None:
            return "not_setlist"
        edit = self.edit_button(walk)
        if edit is None or not api.enabled(self.element(walk, edit)):
            return "no_edit_button"
        if not self.press(walk, edit, click_when_refused=False):
            return "no_edit_on"
        self.edit_on = True                                       # from here the screen is put back
        walk = self.wait(lambda w: w if self.edit_is_on(w) else None, 3.0)
        if walk is None:
            return "no_edit_on"
        self.begin("open_card")
        cards = self.cards(walk)
        if len(cards) < position:
            return "no_card"
        x, y, w, h = cards[position - 1]
        point = (x + w / 2.0, y + h / 2.0)
        windows = self.api.frame(walk["windows"][0])
        if windows and not (windows[0] <= point[0] <= windows[0] + windows[2] and windows[1] <= point[1] <= windows[1] + windows[3]):
            return "no_card"
        if api.pid_at(point[0], point[1]) != api.pid:              # the one click goes only where Playback is under it
            return "covered"
        self.changed()
        self.opened = True
        if not api.click_point(point[0], point[1]):
            return "no_popover"
        walk = self.wait(lambda w: w if self.popover(w) is not None else None, 3.0)
        if walk is None:
            return "no_popover"
        self.begin("verify_title")
        if not self.titled(title):
            return "wrong_song"
        walk, button, why = self.reveal(self.bus_button, LB_LIST, title)
        if why or button is None:
            return why or "no_lyrics_bus_row"
        button, current = self.lyrics_value(walk, self.popover(walk))
        if current == wanted:
            return "already_set"
        if current != expected:
            return "not_user_cues_on_screen"
        self.begin("open_picker")
        if not api.press(self.element(walk, button)):
            api.perform(self.element(walk, button), "AXScrollToVisible")      # the row can be below the visible part of the window
            self.pause(0.3)
            if not api.press(self.element(walk, button)):
                return "no_lyrics_bus_row"
        self.changed()
        # the page changed: the Back button shows, or the Lyrics Bus row is gone (a page with no Back button is not pressed on)
        walk = self.wait(lambda w: w if (self.first(w, role=AX_ROLE_BUTTON, ident=LB_BACK) is not None
                                         or self.first(w, role=AX_ROLE_BUTTON, ident=LB_LYRICS_BUTTON) is None) else None, 4.0)
        if walk is None:
            return "no_picker"
        self.pause(0.5)                                              # the rows fill in a moment after the page
        self.changed()
        walk = self.walk()
        rows = [at for at in self.find(walk, role=AX_ROLE_TEXT, ident=LB_ROW)]
        if not rows:
            # A half-loaded or different page isn't evidence of no template. Only the request form is.
            pop = self.popover(walk)
            request_form = pop is not None and any(
                "Request Production Cues" in label
                for at in self.find(walk, under=pop) for label in self.labels(walk, at)
            )
            return "no_templates_offered" if request_form else "no_picker"
        offers = lambda w: any(label.startswith("ProPresenter ") for at in self.find(w, role=AX_ROLE_TEXT, ident=LB_ROW)      # noqa: E731
                               for label in self.labels(w, at))
        offered = offers(walk)
        walk, named, why = self.reveal(lambda w: self.first(w, role=AX_ROLE_TEXT, ident=LB_ROW, label=wanted), LB_PICKER_LIST)
        if why:
            return why
        if named is None:
            return "no_template_row" if offered or offers(walk) else "no_templates_offered"
        self.begin("choose")
        # Pressed is the text itself. The cell around it answers AXPress with success and does nothing: it has no such action
        # (measured in Playback 8.5.4 on the tracks Mac).
        view = self.list_view(walk, LB_PICKER_LIST)[1]
        self.press(walk, named, click_when_refused=view is None or self.row_in_view(walk, named, view))
        if self.wait(lambda w: self.settings_page(w) is not None or self.bus_button(w) is not None, 4.0) is None:
            return "template_not_chosen"
        if not self.titled(title):
            return "wrong_song"
        self.wait(lambda w: self.bus_button(w) is not None, 1.0)      # the settings can come back at their top, with the row out of view again
        walk, button, why = self.reveal(self.bus_button, LB_LIST, title)
        if why:
            return why
        if button is None:
            return "template_not_chosen"
        # A press while the page still slides in is accepted and lost (measured), so: a moment first, and once more when the window stays
        # as it was. Everything is checked again before each press; Update closes the window in 0.7 s.
        for _ in range(2):
            self.begin("update")
            self.pause(0.5)
            self.changed()
            walk = self.walk()
            pop = self.popover(walk)
            if not self.same_title(self.popover_title(walk, pop) if pop is not None else None, title):
                return "wrong_song"
            if self.lyrics_value(walk, pop)[1] != wanted:
                return "template_not_chosen"
            done = self.first(walk, role=AX_ROLE_BUTTON, ident=LB_DONE, under=pop)
            if done is None or not api.enabled(self.element(walk, done)) or "Update" not in self.labels(walk, done):
                return "no_update"
            if not self.press(walk, done, click_when_refused=False):
                return "no_update"
            if self.wait(lambda w: True if self.popover(w) is None else None, 5.0) is not None:
                self.updated = True
                return "updated"
        return "no_update"                                       # the window is still there: it was not saved (Cancel follows)

    def put_back(self):
        """Cancel (or Back, then Cancel) until no settings window is open; Edit off when this run turned it on. Returns the screen word."""
        self.begin("restore")
        self.limit = self.deadline + self.extra                      # a run that ran out of time still gets these seconds
        for _ in range(8):
            self.changed()
            walk = self.walk()
            pop = self.popover(walk)
            if pop is not None:
                if not self.opened:
                    break                                           # a window this run did not open is a person's: it is left alone
                back = self.first(walk, role=AX_ROLE_BUTTON, ident=LB_BACK, under=pop)
                cancel = self.first(walk, role=AX_ROLE_BUTTON, label="Cancel", under=pop)
                done = self.first(walk, role=AX_ROLE_BUTTON, ident=LB_DONE, under=pop)
                if cancel is not None:
                    self.press(walk, cancel, click_when_refused=False)
                elif back is not None:
                    self.press(walk, back, click_when_refused=False)
                else:
                    break                                           # nothing here this run may press
            elif self.edit_on and self.edit_is_on(walk):
                edit = self.edit_button(walk)
                if edit is None:
                    break
                self.press(walk, edit, click_when_refused=False)
            else:
                break
            self.pause(0.5)
        self.changed()
        walk = self.walk()
        if self.popover(walk) is not None:
            return "popover_left_open"
        if self.edit_on and self.edit_is_on(walk):
            return "edit_left_on"
        return "restored"


def ax_lyrics_bus(mode, budget, title="", position=1, lines=1, current=LB_USER_CUES):
    """One native screen run; the last stdout line is the reply. `current` is the exact Lyrics Bus choice expected on screen."""
    def say(line):
        print(line, flush=True)
    pid = playback_pid()
    if pid is None:
        say("playback_not_running|restored")
        return 0
    try:
        api = AXNative(pid)
    except OSError as e:
        say("ax_unavailable|%s" % e)
        return 0
    try:
        run = AXLyricsBus(api, emit=say, budget=budget)
        reply = run.run(mode, title, position, lines, current)
        if api.own_input is not None:
            say("own_input %.3f" % api.own_input)
        say(reply)
    finally:
        api.close()
    return 0


class LyricsBusSwitch:
    """Sets one song's Lyrics Bus template in Playback, when every precondition holds, one run at a time, at most one run per song per 10
    minutes (unless a person pressed Check now). `request(body)` answers `(http status, answer)`. The answer's `state` is `set` (with `cues`), `not_offered`, `refused` (nothing
    touched, `why` says what was in the way) or `failed` (the screen was used; `why` says where it stopped; `screen` says what state it was
    left in). The clock, the sleep, the Mac's idle time, whether Playback runs, the child process and the database reads are all injectable."""

    def __init__(self, clock=None, sleep=None, runner=None):
        self.clock = clock or time.time
        self.sleep = sleep or time.sleep
        self.runner = runner or self._spawn          # runner(mode, title, position, lines, timeout, current) -> (stdout, returncode, stderr)
        self.flight = threading.Lock()               # one run at a time
        self.guard = threading.Lock()                # the fields below
        self.last_by_song = {}                       # setlist song id -> unix seconds of the last run that touched the screen
        self.ended_by_song = {}                      # ... and the state that run ended with
        self.own_input = None                        # when the last run made its own last click (see `nobody_since`)
        self.state, self.why, self.last_attempt, self.last_song, self.last_seconds = None, None, None, None, None

    # -- what the Mac says (replaced in the tests)
    def playback_running(self):
        return REMOTE.playback_running()

    def idle_seconds(self):
        return REMOTE.idle_seconds()

    def nobody_since(self, idle):
        """The last input on this Mac was the last run's own click: that run began after a quiet minute, and nobody touched the keyboard or
        mouse after it. Without this the next song of a setlist would wait for the helper itself (measured on the rig: the click on a
        song's card sets macOS's idle time back to 0). A run that was killed reports no click, so the full minute counts again."""
        return self.own_input is not None and self.clock() - idle <= self.own_input + LB_OWN_INPUT_S

    def permission_missing(self):
        return PERMISSION.trusted() is False

    def library_song(self, setlist_song_id, position):
        """(row, rows) of the open setlist: the song at `position` (from 1) when it is this song, with its Lyrics Bus choice and the number of
        lyric-bus events it has now. A read of the database copy, nothing more. Raises LookupError when the library cannot be read."""
        LIB.refresh(force=True)
        sheet = LIB.find_setlist("current")
        if sheet is None:
            return None
        songs = LIB.song_rows("where s.ZSETLIST = ? order by s.ZORDER", sheet["z_pk"])
        if position < 1 or position > len(songs):
            return None
        row = songs[position - 1]
        if row.get("setlistsongid") != setlist_song_id:
            return None
        return row

    def song_state(self, row):
        """(ZLYRICCUETYPEID, lyric-bus events) of a song now."""
        found = LIB.query("select s.ZLYRICCUETYPEID as t, (select count(*) from ZMIDIEVENT m where m.ZSONG = s.Z_PK and m.ZBUSID = 1 and m.ZNOTE = 19) as n "
                          "from ZSONG s where s.Z_PK = ?", row["z_pk"])
        return (found[0]["t"], found[0]["n"]) if found else (None, 0)

    def setlist_titles(self):
        """The names of the open setlist's songs, in order (the same read as `library_song`)."""
        sheet = LIB.find_setlist("current")
        return [str(s.get("title") or "") for s in LIB.song_rows("where s.ZSETLIST = ? order by s.ZORDER", sheet["z_pk"])] if sheet else []

    def song_events(self, row):
        """Count all Lyrics Bus events (even ones that would not be usable as slides) and find the newest slide event."""
        found = LIB.query("select count(*) as own, max(case when ZNOTE = 19 then Z_PK end) as newest "
                          "from ZMIDIEVENT where ZSONG = ? and ZBUSID = 1", row["z_pk"])
        if not found:
            raise LookupError("no cue reading")
        return found[0]["own"], found[0]["newest"]

    def _spawn(self, mode, title, position, lines, timeout, current=LB_USER_CUES):
        budget = 5.0 if mode == "restore" else LB_UI_BUDGET_S
        args = [sys.executable or "/usr/bin/python3", "-u", os.path.abspath(__file__), "ax-lyrics-bus", mode,
                str(budget), title, str(position), str(lines), current]
        done = subprocess.run(args, capture_output=True, text=True, timeout=timeout)
        return done.stdout or "", done.returncode, done.stderr or ""

    # -- answers
    def _answer(self, state, why=None, **more):
        body = {"state": state}
        if why:
            body["why"] = why
            body["text"] = LB_MESSAGES.get(why, LB_MESSAGES["error"])
        body.update(more)
        return body

    def _note(self, request, answer, began):
        seconds = max(0.0, self.clock() - began)
        with self.guard:
            self.state, self.why, self.last_song, self.last_seconds = answer["state"], answer.get("why"), request["setlist_song_id"], round(seconds, 1)
            self.last_attempt = began
            if self.last_by_song.get(request["setlist_song_id"]) == began:
                self.ended_by_song[request["setlist_song_id"]] = answer["state"]
        log.info("lyrics bus: song %s %s (%s) in %.1f s", request["setlist_song_id"], answer["state"], answer.get("why") or answer.get("cues", ""), seconds)
        return answer

    def status(self):
        """What /health says: the switch is there, and how the last request ended."""
        with self.guard:
            last = None if self.last_attempt is None else {"state": self.state, "why": self.why, "song": self.last_song, "seconds": self.last_seconds,
                                                           "at_utc": iso_utc(self.last_attempt)}
        # `replace` (0.7.0): this helper takes `replace_template`, a change from one ProPresenter template to another.
        return {"enabled": bool(CFG.get("lyrics_bus", True)), "running": self.flight.locked(), "last": last, "replace": True}

    # -- the request
    @staticmethod
    def parse(body):
        """The request as a dict, or ValueError with a plain reason."""
        try:
            request = json.loads(body.decode("utf-8")) if isinstance(body, (bytes, bytearray)) else body
        except ValueError:
            raise ValueError("the request is not JSON")
        if not isinstance(request, dict):
            raise ValueError("the request is not in the expected shape")
        allowed = ("setlist_song_id", "content_id", "title", "position", "template_lines", "playback_stopped_for_s")
        if set(request) - set(allowed) - {"replace_template", "check_now"} or any(k not in request for k in allowed):
            raise ValueError("the request needs exactly: %s (and may have replace_template and check_now)" % ", ".join(allowed))
        for flag in ("replace_template", "check_now"):
            if not isinstance(request.get(flag, False), bool):
                raise ValueError("%s must be true or false" % flag)
        whole = lambda v: isinstance(v, int) and not isinstance(v, bool)         # noqa: E731
        if not whole(request["setlist_song_id"]) or request["setlist_song_id"] < 1:
            raise ValueError("setlist_song_id must be a whole number")
        if not whole(request["content_id"]) or request["content_id"] < 1:
            raise ValueError("content_id must be a whole number")
        if not whole(request["position"]) or not 1 <= request["position"] <= 500:
            raise ValueError("position must be a whole number from 1")
        if request["template_lines"] not in (1, 2, 4) or not whole(request["template_lines"]):
            raise ValueError("template_lines must be 1, 2 or 4")
        title = request["title"]
        if not isinstance(title, str) or not 1 <= len(title) <= 200 or any(ord(c) < 32 for c in title):
            raise ValueError("title must be plain text of 1 to 200 characters")
        stopped = request["playback_stopped_for_s"]
        if isinstance(stopped, bool) or not isinstance(stopped, (int, float)) or not 0 <= stopped < float("inf"):
            raise ValueError("playback_stopped_for_s must be a number of seconds")
        return request

    def request(self, body):
        try:
            request = self.parse(body)
        except ValueError as e:
            return 400, {"error": str(e)}
        if not self.flight.acquire(False):
            return 200, self._answer("refused", "busy")
        # Both controls drive Playback's screen. Hold the Remote Connections flight too, so a GET can't start its AX step mid-run.
        if not REMOTE.flight.acquire(False):
            self.flight.release()
            return 200, self._answer("refused", "busy")
        began = self.clock()
        try:
            return 200, self._note(request, self._attempt(request, began), began)
        except Exception:
            log.exception("lyrics bus")
            return 200, self._note(request, self._answer("failed", "error"), began)
        finally:
            REMOTE.flight.release()
            self.flight.release()

    def _refuse(self, why):
        return self._answer("refused", why)

    def _attempt(self, request, began):
        sid = request["setlist_song_id"]
        if not CFG.get("lyrics_bus", True):
            return self._refuse("off")
        if request["playback_stopped_for_s"] < LB_MIN_STOPPED_S:
            return self._refuse("playback_not_stopped")
        running = self.playback_running()
        if running is False:
            return self._refuse("playback_not_running")
        if running is None:
            return self._refuse("playback_not_running")
        if self.permission_missing():
            return self._refuse("needs_permission")
        with self.guard:
            last, ended = self.last_by_song.get(sid), self.ended_by_song.get(sid)
        # A person who pressed Check now (0.7.1) may try again at once; every other guard still holds.
        if last is not None and 0 <= began - last < LB_PER_SONG_S and not request.get("check_now"):
            return self._answer("refused", "recent", retry_after_s=int(math.ceil(LB_PER_SONG_S - (began - last))), last=ended)
        idle = self.idle_seconds()
        if idle is None or (idle < max(60.0, float(CFG.get("lyrics_bus_idle_s", 60.0))) and not self.nobody_since(idle)):
            return self._refuse("user_busy")
        try:
            row = self.library_song(sid, request["position"])
            if row is None or (row.get("contentid") is not None and row.get("contentid") != request["content_id"]):
                return self._refuse("song_not_found")
            type_id, cues = self.song_state(row)
            own, newest = self.song_events(row)
            titles = self.setlist_titles()
        except LookupError:
            return self._refuse("song_not_found")
        previous = LB_USER_CUES
        if type_id == LB_USER_CUES_ID:
            if own or cues:
                return self._refuse("own_cues")                   # a person's own work: never overwritten
        else:
            previous = next((LB_TEMPLATES[lines] for lines, cue_id in LB_TYPE_IDS.items() if cue_id == type_id), None)
            if not request.get("replace_template") or previous is None:
                return self._refuse("not_user_cues")
            if type_id == LB_TYPE_IDS[request["template_lines"]]:
                return self._refuse("already_set")
        if len(titles) < request["position"] or not AXLyricsBus.same_title(titles[request["position"] - 1], request["title"]):
            return self._refuse("song_not_found")
        if sum(1 for name in titles if AXLyricsBus.same_title(name, request["title"])) > 1:
            return self._refuse("same_title")
        with self.guard:
            self.last_by_song[sid] = began                    # from here the screen is used: one run per song per 10 minutes
        self.own_input = None
        lines = request["template_lines"]
        try:
            out, code, err = self.runner("set", request["title"], request["position"], lines, LB_HARD_S, previous)
        except subprocess.TimeoutExpired as stopped:
            steps, running_step = progress_steps(stopped.stdout if stopped.stdout is not None else stopped.output)
            if steps:
                log.info("lyrics bus steps: %s", format_steps(steps))
            screen = self.put_back_after_kill()
            return self._answer("failed", "timeout", step=running_step, screen=screen)
        except OSError:
            return self._answer("failed", "error")
        self.own_input = own_input_at(out)
        steps, _ = progress_steps(out)
        if steps:
            log.info("lyrics bus steps: %s", format_steps(steps))
        lines_out = (out or "").strip().splitlines()
        reply = lines_out[-1].strip() if lines_out else ""
        parts = reply.split("|")
        outcome, screen = parts[0], parts[-1] if len(parts) > 1 else "unknown"
        if screen not in ("restored", "edit_left_on", "popover_left_open", "unknown"):
            screen = "unknown"
        if outcome == "ax_unavailable":
            return self._answer("failed", "ax_unavailable", screen=screen)
        if outcome in ("updated", "no_templates_offered", "no_template_row") and screen != "restored":
            return self._answer("failed", "error", screen=screen)
        if outcome == "updated":
            return self._after_update(row, request, screen, type_id, newest)
        if outcome in ("no_templates_offered", "no_template_row"):
            return self._answer("not_offered", outcome, screen=screen)
        if outcome in LB_REFUSED:
            return self._answer("refused", outcome, screen=screen)
        if outcome == "timeout":
            return self._answer("failed", "timeout", step=parts[1] if len(parts) > 2 else None, screen=screen)
        if outcome in LB_MESSAGES and outcome not in ("off", "busy", "recent"):
            return self._answer("failed", outcome, screen=screen)
        if code != 0 or outcome == "error" or not reply:
            log.warning("lyrics bus: the screen run ended badly (exit %s): %s", code, (err or reply)[:200])
        return self._answer("failed", "error", screen=screen)

    def put_back_after_kill(self):
        """After a killed run: one short run that only presses Cancel and Edit. Returns the screen word it reports."""
        try:
            out, _code, _err = self.runner("restore", "", 1, 1, LB_RESTORE_S)
        except Exception:
            return "unknown"
        lines = (out or "").strip().splitlines()
        word = lines[-1].strip().split("|")[-1] if lines else "unknown"
        return word if word in ("restored", "edit_left_on", "popover_left_open") else "unknown"

    def _after_update(self, row, request, screen, old_type, old_newest):
        """Update was pressed. Playback makes the cue events itself, from MultiTracks, in about 12 s: wait for the choice and the events to be
        in the database copy (a read only). A song that had a template has its old events until then, so the choice must be another one than
        before and the events must be new ones."""
        wanted = LB_TYPE_IDS[request["template_lines"]]
        until = self.clock() + LB_WAIT_S
        seen = (None, 0)
        while True:
            try:
                LIB.refresh(force=True)
                seen, newest = self.song_state(row), self.song_events(row)[1]
            except LookupError:
                newest = old_newest
            type_id, cues = seen
            was_empty = old_type == LB_USER_CUES_ID
            fresh = was_empty or (type_id != old_type and newest != old_newest)
            # The ids of 2 and 4 Line are presumed. From empty User Cues another new id (never 1 Line's) still means the template is set.
            unmeasured = was_empty and request["template_lines"] != 1 and type_id is not None and type_id > LB_TYPE_IDS[1]
            if fresh and cues > 0 and (type_id == wanted or unmeasured):
                if type_id != wanted:
                    log.warning("lyrics bus: %d Line Template was saved as id %s (presumed %s)", request["template_lines"], type_id, wanted)
                return self._answer("set", cues=cues, type_id=type_id, screen=screen)
            if self.clock() >= until:
                return self._answer("failed", "cues_not_created", screen=screen)
            self.sleep(1.0)


LYRICS = LyricsBusSwitch()


# ---------------------------------------------------------------- key authentication
def auth_mode():
    """'none' (no key set: the 0.2.0 behaviour), 'key' (requests must be signed) or 'locked' (a key is set but unusable:
    every request but the bare /health is refused)."""
    key = CFG.get("key")
    if key is None or key == "":
        return "none"
    return "key" if isinstance(key, str) and len(key) >= MIN_KEY_LENGTH else "locked"


def auth_label():
    """What /health says about authentication."""
    return {"none": "none", "key": "key", "locked": "key_too_short"}[auth_mode()]


def sign(key, target, stamp, method="GET", body=None):
    """The signature: hex HMAC-SHA256, keyed with the key, of "GET\\n" + path-with-query + "\\n" + time. A request with a body
    (POST /update) signs "POST\\n" + path-with-query + "\\n" + time + "\\n" + the hex SHA-256 of the body, so the body cannot be
    swapped under a good signature."""
    message = "%s\n%s\n%s" % (method, target, stamp)
    if body is not None:
        message += "\n" + hashlib.sha256(body).hexdigest()
    return hmac.new(key.encode("utf-8"), message.encode("utf-8"), hashlib.sha256).hexdigest()


def signature_ok(key, target, stamp, sig, now, method="GET", body=None):
    """True only for a numeric time inside the window and a signature that matches (constant-time compare)."""
    if not isinstance(stamp, str) or not isinstance(sig, str) or not re.fullmatch(r"[0-9]{1,12}", stamp):
        return False
    if abs(now - int(stamp)) > TIME_WINDOW_S:
        return False
    return hmac.compare_digest(sign(key, target, stamp, method, body).encode(), sig.strip().lower().encode("utf-8", "replace"))


class FailureThrottle:
    """Counts bad signatures per client address: FAIL_LIMIT within FAIL_WINDOW_S blocks that address for BLOCK_S.
    The table holds at most FAIL_TABLE_MAX addresses (expired ones go first, then the oldest idle one), so a flood
    of made-up addresses cannot grow it. It also decides which rejections may be written to the log."""

    def __init__(self, clock=None):
        self.clock = clock or (lambda: _now())
        self.lock = threading.Lock()
        self.table = collections.OrderedDict()      # address -> {"times": [...], "until": float, "logged": float}
        self.logged = collections.deque()

    def blocked_for(self, addr):
        """Seconds left of the block on this address (0 when it is not blocked)."""
        now = self.clock()
        with self.lock:
            e = self.table.get(addr)
            if not e or not e["until"]:
                return 0
            left = e["until"] - now
            if 0 < left <= BLOCK_S:
                return left
            e["until"] = 0                          # over (or the clock moved back): let the address try again
            if not e["times"]:
                del self.table[addr]
            return 0

    def failed(self, addr):
        """Note one bad signature. Returns True when it may be written to the log."""
        now = self.clock()
        with self.lock:
            e = self.table.pop(addr, None) or {"times": [], "until": 0, "logged": None}
            self.table[addr] = e                    # newest last
            e["times"] = [t for t in e["times"] if 0 <= now - t < FAIL_WINDOW_S] + [now]
            if len(e["times"]) >= FAIL_LIMIT:
                e["until"], e["times"] = now + BLOCK_S, []
            self._trim(now)
            while self.logged and now - self.logged[0] >= FAIL_WINDOW_S:
                self.logged.popleft()
            recent = e["logged"] is not None and 0 <= now - e["logged"] < LOG_ADDR_EVERY_S
            if recent or len(self.logged) >= LOG_GLOBAL_MAX:
                return False
            e["logged"] = now
            self.logged.append(now)
            return True

    def _trim(self, now):
        if len(self.table) <= FAIL_TABLE_MAX:
            return
        for addr in [a for a, e in self.table.items() if (e["logged"] is None or now - e["logged"] >= FAIL_WINDOW_S) and (not e["until"] or e["until"] <= now)
                     and not any(0 <= now - t < FAIL_WINDOW_S for t in e["times"])]:
            del self.table[addr]
        while len(self.table) > FAIL_TABLE_MAX:     # still full: drop the oldest address that is not blocked, else the oldest
            victim = next((a for a, e in self.table.items() if not e["until"]), next(iter(self.table)))
            del self.table[victim]


THROTTLE = FailureThrottle()


def secure_config_file(path):
    """The key sits in config.json: when the file is readable by others, make it 600 (and say so)."""
    try:
        if os.stat(path).st_mode & 0o077:
            os.chmod(path, 0o600)
            log.warning("%s was readable by other users; set it to mode 600", path)
    except OSError:
        pass


# ---------------------------------------------------------------- HTTP
def _allowed_ips():
    ips = {"127.0.0.1"} | set(CFG["allowed_local_ips"])
    addrs = interface_addrs()
    for n in CFG["allow_interfaces"]:
        if n in addrs:
            ips.add(addrs[n])
    return ips


INDEX = {
    "name": "playback-library", "version": __version__,
    "endpoints": {
        "/health": "can the agent read Playback's library", "/setlists": "setlists, newest first (?limit=)",
        "/setlists/current": "the setlist Playback opened last", "/setlists/latest": "the setlist with the newest performance date",
        "/setlists/{id|YYYY-MM-DD}": "one setlist with its songs (key, BPM, length, links)",
        "/songs/{setlist_song_id}": "everything about one song: key, arrangement, sections, tempo, stems, cues, MIDI, links",
        "/songs/{id}/waveform": "waveform numbers (?points_per_second=4&clock=performed|original)",
        "/songs/{id}/beats": "beat times (?level=accents|quarters|eighths|sixteenths&clock=performed|original)",
        "/songs/{id}/artwork": "the song's cover picture (JPEG or PNG bytes, cacheable by its ETag)",
        "/library": "every song Playback holds (?q=title text)", "/outputs": "sound card and how the stems are routed",
        "/history": "recorded changes of key/arrangement for this week's songs (?setlist=&song=)",
        "POST /permission/request": "ask macOS to show its Allow window for the Accessibility permission (signed; once a minute)",
        "POST /lyrics-bus": "set one song's Lyrics Bus template in Playback, on its own screen (signed; only while the Mac is idle and Playback is stopped)",
        "POST /update": "install a new version of this script that the StagePilot project signed (docs/api.md, \"Updates\")",
        "POST /restart": "restart this helper (signed like /update, empty body; 202, or 409 while a remote switch or Lyrics Bus step runs, 429 within 30 s of another)"}}


IDLE_TIMEOUT_S = 60.0  # an idle (kept-alive) connection is closed after this; see 0.6.1 above


def restart_blocker():
    """None, or the words for what POST /restart must not cut in the middle."""
    if LYRICS.flight.locked():
        return "A Lyrics Bus step is running on Playback's screen."
    if REMOTE.flight.locked():
        return "The Remote Connections switch is being set."
    if UPDATE_LOCK.locked():
        return "An update is being installed."
    return None


class Handler(TrackedHandlerMixin, BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    timeout = IDLE_TIMEOUT_S

    def log_message(self, *a):
        pass

    def _json(self, obj, code=200, headers=None):
        b = json.dumps(obj).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Cache-Control", "no-store")
        for k, v in (headers or {}).items():
            self.send_header(k, v)
        self.send_header("Content-Length", str(len(b)))
        self.end_headers()
        self.wfile.write(b)

    def _blob(self, blob):
        if self.headers.get("If-None-Match") == blob.etag:
            self.send_response(304)
            self.send_header("ETag", blob.etag)
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        self.send_response(200)
        self.send_header("Content-Type", blob.content_type)
        self.send_header("X-Content-Type-Options", "nosniff")
        self.send_header("Cache-Control", "private, max-age=86400")
        self.send_header("ETag", blob.etag)
        self.send_header("Content-Length", str(len(blob.data)))
        self.end_headers()
        self.wfile.write(blob.data)

    def _permitted(self):
        # With a key the network limits are optional extras: they apply only when the config names something.
        limited = auth_mode() == "none" or CFG["allow_interfaces"] or CFG["allowed_local_ips"]
        if limited and self.connection.getsockname()[0] not in _allowed_ips():
            self._json({"error": "not available on this interface"}, 403)
            return False
        clients = CFG["allow_clients"]
        if clients and self.client_address[0] not in clients and self.client_address[0] != "127.0.0.1":
            self._json({"error": "not available to this address"}, 403)
            return False
        return True

    def do_POST(self):
        route = self.path.partition("?")[0].rstrip("/")
        if route == "/update":
            return self._update()
        if route == "/restart":
            return self._restart()
        if route == "/permission/request":
            return self._permission_request()
        if route == "/lyrics-bus":
            return self._lyrics_bus()
        self._json({"error": "read-only"}, 405)

    def do_PUT(self):
        self._json({"error": "read-only"}, 405)

    do_DELETE = do_PUT

    def _authorized_update(self, body, loopback_ok=False):
        """Key mode gate for a POST: the signature must cover the method, the target, the time and the body. True: carry on.
        False: the answer (401 or 429) has been sent. A helper without a usable key takes no updates; `loopback_ok` lets a helper
        without a key answer a request from this Mac itself (the installer) and nobody else."""
        addr = self.client_address[0]
        left = THROTTLE.blocked_for(addr)
        if left:
            self._json({"error": "too many bad requests"}, 429, {"Retry-After": str(int(left) + 1), "Connection": "close"})
            return False
        stamp, sig = self.headers.get("X-PBL-Time"), self.headers.get("X-PBL-Sig")
        if auth_mode() == "key" and stamp is not None and sig is not None and signature_ok(CFG["key"], self._target(), stamp, sig, _now(), "POST", body):
            return True
        if loopback_ok and auth_mode() == "none" and addr == "127.0.0.1":
            return True
        if THROTTLE.failed(addr):
            log.warning("rejected POST request from %s: bad signature", addr)
        self._json({"error": "key required"}, 401, {"Connection": "close"})
        return False

    def _update(self):
        """POST /update: install a new version of this script that the StagePilot project signed. The checks run in this order and
        the first one that fails answers (and nothing has changed): the caller is on the local network; the request is signed with
        the key, over its body too; the signature on SHA256SUMS is the project's; every file matches SHA256SUMS; the files are
        exactly the ones this helper takes; the version is higher than the one that runs; every .py compiles."""
        self.close_connection = True                    # a refused request leaves its body unread, so the connection ends with the answer
        close = {"Connection": "close"}
        if not peer_is_private(self.client_address[0]):
            return self._json({"error": "updates are accepted from the local network only"}, 403, close)
        if not self._permitted():
            return
        try:
            length = int(self.headers.get("Content-Length") or "")
        except ValueError:
            return self._json({"error": "the request needs a Content-Length"}, 411, close)
        if length < 0 or length > UPDATE_MAX_BYTES:
            return self._json({"error": "the update is larger than %d bytes" % UPDATE_MAX_BYTES}, 413, close)
        body = self.rfile.read(length)
        if len(body) != length:
            return self._json({"error": "the request ended early"}, 400, close)
        if not self._authorized_update(body):
            return
        try:
            request = json.loads(body.decode("utf-8"))
        except ValueError:
            return self._json({"error": "the request is not JSON"}, 400, close)
        if not isinstance(request, dict):
            return self._json({"error": "the request is not in the expected shape"}, 400, close)
        if not UPDATE_LOCK.acquire(False):
            return self._json({"error": "another update is being installed"}, 409, close)
        try:
            version, data = check_update(request, UPDATE_FILES, "playback_library.py", __version__)
            failed = read_marker(APP_DIR, "update-failed")
            if failed and failed.get("version") == version:
                raise UpdateRejected("Version %s was installed here before and did not start. Run the setup command on this computer instead." % version, 409)
            apply_update(APP_DIR, data, __version__, version)
        except UpdateRejected as e:
            return self._json({"error": e.message}, e.status, close)
        except OSError:
            log.exception("update could not be written")
            return self._json({"error": "the update could not be written on this computer"}, 500, close)
        finally:
            UPDATE_LOCK.release()
        log.info("update %s -> %s installed; stopping so the new version starts", __version__, version)
        self._json({"updating": True, "from": __version__, "to": version}, 200, close)
        schedule_restart(self.server)

    def _restart(self):
        """POST /restart (empty body): stop this helper so the service manager (launchd, KeepAlive) starts it again, as after an update.
        Signed exactly like /update (the method, the target, the time and the body hash), from the local network only. 202 and exit 0 about
        half a second later; 409 while a remote switch or a Lyrics Bus step runs; 429 within 30 s of another accepted restart."""
        self.close_connection = True
        close = {"Connection": "close"}
        if not peer_is_private(self.client_address[0]):
            return self._json({"error": "a restart is accepted from the local network only"}, 403, close)
        if not self._permitted():
            return
        try:
            length = int(self.headers.get("Content-Length") or "0")
        except ValueError:
            return self._json({"error": "bad Content-Length"}, 400, close)
        if length != 0:
            return self._json({"error": "this request carries no data"}, 413, close)
        if not self._authorized_update(b""):
            return
        status, answer, headers = RES.manual_restart(restart_blocker())
        self._json(answer, status, dict(headers, Connection="close"))

    def _permission_request(self):
        """POST /permission/request: make macOS show its Allow window for the Accessibility permission (and the System Events question),
        once a minute at most. Signed like every other request (over the method, the target, the time and the body, which is empty); a
        helper without a key answers only a request from this Mac itself. The answer is the new state. It grants nothing and changes
        nothing in Playback."""
        if not self._permitted():
            return
        try:
            length = int(self.headers.get("Content-Length") or "0")
        except ValueError:
            return self._json({"error": "bad Content-Length"}, 400, {"Connection": "close"})
        if length < 0 or length > 1024:
            self.close_connection = True
            return self._json({"error": "this request carries no data"}, 413, {"Connection": "close"})
        body = self.rfile.read(length)
        if len(body) != length:
            return self._json({"error": "the request ended early"}, 400, {"Connection": "close"})
        if not self._authorized_update(body, loopback_ok=True):
            return
        try:
            code, answer = PERMISSION.request()
        except Exception:
            log.exception("permission request")
            return self._json({"error": "internal error, see the agent log"}, 500)
        self._json(answer, code, {"Retry-After": str(answer["retry_after_s"])} if code == 429 else None)

    def _lyrics_bus(self):
        """POST /lyrics-bus {setlist_song_id, content_id, title, position, template_lines, playback_stopped_for_s[, replace_template, check_now]}: set one song's Lyrics Bus
        template on Playback's own screen (the class LyricsBusSwitch says when, and how it is checked). Signed like /update (the method, the
        target, the time and the body): a helper with no key, an unsigned request and an address outside the allow-lists are all refused, and
        so is anyone who is not on the local network. The answer comes when the run is over (up to about 90 seconds)."""
        self.close_connection = True
        close = {"Connection": "close"}
        if not peer_is_private(self.client_address[0]):
            return self._json({"error": "this is accepted from the local network only"}, 403, close)
        if not self._permitted():
            return
        try:
            length = int(self.headers.get("Content-Length") or "")
        except ValueError:
            return self._json({"error": "the request needs a Content-Length"}, 411, close)
        if length < 0 or length > LB_MAX_BODY:
            return self._json({"error": "the request is larger than %d bytes" % LB_MAX_BODY}, 413, close)
        body = self.rfile.read(length)
        if len(body) != length:
            return self._json({"error": "the request ended early"}, 400, close)
        if not self._authorized_update(body):
            return
        try:
            code, answer = LYRICS.request(body)
        except Exception:
            log.exception("lyrics bus request")
            return self._json({"error": "internal error, see the agent log"}, 500, close)
        self._json(answer, code, close)

    def _target(self):
        """The request target exactly as the client sent it (path and query), which is what it signed."""
        words = getattr(self, "requestline", "").split()
        return words[1] if len(words) == 3 else self.path

    def _authorized(self, path):
        """Key mode gate. True: carry on with the normal answer. False: the answer (401 or 429) has been sent.
        Only the bare /health may go unsigned; it then answers the minimal body and nothing else."""
        addr = self.client_address[0]
        left = THROTTLE.blocked_for(addr)
        if left:
            self._json({"error": "too many bad requests"}, 429, {"Retry-After": str(int(left) + 1)})
            return False
        mode = auth_mode()
        stamp, sig = self.headers.get("X-PBL-Time"), self.headers.get("X-PBL-Sig")
        if mode == "key" and stamp is not None and sig is not None and signature_ok(CFG["key"], self._target(), stamp, sig, _now()):
            return True
        if path.rstrip("/") == "/health" and (mode == "locked" or (stamp is None and sig is None)):
            self._json({"ok": True, "name": "playback-library", "version": __version__, "auth": "required", "restart": RESTART_LEVEL})
            return False
        if THROTTLE.failed(addr):
            log.warning("rejected request from %s: bad signature", addr)
        self._json({"error": "key required"}, 401)
        return False

    def do_GET(self):
        if self._serve():
            try:
                REMOTE.kick()        # the answer has been sent; look at Remote Connections in the background (never delays or fails it)
            except Exception:
                log.exception("remote switch")

    def _serve(self):
        """Answer a GET. True when the request was an authenticated data request (everything except a refused request and the
        bare, unsigned /health), whatever the answer was."""
        if not self._permitted():
            return False
        path, _, query = self.path.partition("?")
        if auth_mode() != "none" and not self._authorized(path):
            return False
        unsigned_health = path.rstrip("/") == "/health" and self.headers.get("X-PBL-Sig") is None
        self._answer(path, query)
        return not unsigned_health

    def _answer(self, path, query):
        q = {k: urllib.parse.unquote_plus(v) for k, v in (p.split("=", 1) for p in query.split("&") if "=" in p)}
        try:
            body = route(path.rstrip("/") or "/", q)
        except LookupError as e:
            return self._json({"error": str(e)}, 503)
        except ValueError as e:
            return self._json({"error": str(e)}, 400)
        except Exception:
            log.exception("request %s", self.path)
            return self._json({"error": "internal error, see the agent log"}, 500)
        if body is None:
            return self._json({"error": "not found"}, 404)
        if isinstance(body, Blob):
            return self._blob(body)
        self._json(body)


def _num(q, name, default, lo, hi):
    try:
        v = float(q.get(name, default))
    except ValueError:
        raise ValueError("%s must be a number" % name)
    return max(lo, min(hi, v))


def route(path, q):
    if path in ("/", "/index.json"):
        return INDEX
    if path == "/health":
        return LIB.health()
    if path == "/setlists":
        return {"setlists": LIB.setlists(int(_num(q, "limit", 30, 1, 200)))}
    m = re.match(r"^/setlists/([^/]+)$", path)
    if m:
        return LIB.setlist(urllib.parse.unquote(m.group(1)))
    if path == "/library":
        return {"songs": LIB.library(q.get("q"), int(_num(q, "limit", 500, 1, 2000)))}
    if path == "/outputs":
        return LIB.outputs()
    if path == "/history":
        sid = q.get("song")
        sl = q.get("setlist")
        return {"history": LIB.history(int(sl) if sl and sl.isdigit() else None, int(sid) if sid and sid.isdigit() else None)}
    m = re.match(r"^/songs/(\d+)(?:/(waveform|beats|artwork))?$", path)
    if m:
        sid, what = int(m.group(1)), m.group(2)
        clock = q.get("clock", "performed")
        if clock not in ("performed", "original"):
            raise ValueError("clock must be performed or original")
        if what == "artwork":
            return LIB.artwork(sid)
        if what == "waveform":
            return LIB.waveform(sid, _num(q, "points_per_second", 4, 1, 64), clock)
        if what == "beats":
            level = q.get("level", "accents")
            if level not in SCALE_NAMES:
                raise ValueError("level must be one of %s" % ", ".join(SCALE_NAMES))
            return LIB.beats(sid, level, clock)
        return LIB.song(sid)
    return None


class Server(GuardedServerMixin, ThreadingHTTPServer):
    daemon_threads = True
    allow_reuse_address = True


UPDATE_LOCK = threading.Lock()


def schedule_restart(server):
    """Stop serving half a second after the answer went out; run() then returns and the process exits 0, and the service
    manager (launchd, KeepAlive) starts the new version."""
    threading.Timer(0.5, server.shutdown).start()


# ---------------------------------------------------------------- command line
def load_config(path):
    global CONFIG_PATH
    CONFIG_PATH = path
    CFG.clear()
    CFG.update(DEFAULTS)
    if os.path.exists(path):
        with open(path) as f:
            CFG.update(json.load(f))


def setup_logging():
    os.makedirs(os.path.dirname(CFG["log_file"]), exist_ok=True)
    log.setLevel(logging.INFO)
    h = logging.handlers.RotatingFileHandler(CFG["log_file"], maxBytes=1_000_000, backupCount=3)
    h.setFormatter(logging.Formatter("%(asctime)s %(levelname)s %(message)s"))
    log.addHandler(h)


def run():
    setup_logging()
    shown = {k: v for k, v in CFG.items() if k not in ("log_file", "key")}
    shown["key"] = {"none": "not set", "key": "set", "locked": "set but too short"}[auth_mode()]       # never the key itself
    log.info("playback-library %s starting; config=%s", __version__, json.dumps(shown))
    change = raise_file_limit()
    if change:
        log.info("open-file limit %d -> %d", *change)
    if auth_mode() == "locked":
        log.error("The key in config.json is not usable (it must be text of at least %d characters). Refusing every request "
                  "except the bare /health until a proper key is installed: run the installer again with --key-file.", MIN_KEY_LENGTH)
    elif auth_mode() == "key":
        secure_config_file(CONFIG_PATH)
    os.makedirs(CFG["data_dir"], exist_ok=True)
    if finish_interrupted_update(APP_DIR):
        log.warning("an update was interrupted; it has been completed")
    threading.Thread(target=LIB.watch_loop, daemon=True).start()
    server = Server((CFG["bind"], CFG["port"]), Handler)
    start_resources(server, CONFIG_PATH)
    try:
        server.serve_forever()
    finally:
        server.drain(RESTART_GRACE_S)
        server.server_close()


def check():
    h = LIB.health()
    print(json.dumps(h, indent=2))
    return 0 if h["database"] == "ok" else 1


def dump(args):
    what = args[0] if args else "health"
    if what == "health":
        out = LIB.health()
    elif what == "setlists":
        out = route("/setlists", {})
    elif what in ("current", "latest"):
        out = LIB.setlist(what)
    elif what in ("library", "outputs", "history"):
        out = route("/" + what, {})
    elif what in ("song", "waveform", "beats") and len(args) > 1 and args[1].isdigit():
        out = route("/songs/%s%s" % (args[1], "" if what == "song" else "/" + what), {})
    else:
        print(__doc__)
        return 2
    print(json.dumps(out, indent=1))
    return 0


def main(argv):
    load_config(os.environ.get("PLAYBACK_LIBRARY_CONFIG", DEFAULT_CONFIG_PATH))
    cmd = argv[1] if len(argv) > 1 else "run"
    if cmd == "run":
        run()
    elif cmd == "check":
        return check()
    elif cmd == "dump":
        return dump(argv[2:])
    elif cmd == "ax-switch" and len(argv) > 3:                 # started by the agent itself: one native run of the Remote Connections switch
        return ax_switch(argv[2], float(argv[3]))
    elif cmd == "ax-lyrics-bus" and len(argv) > 6:             # started by the agent itself: one native run of the Lyrics Bus screen part
        return ax_lyrics_bus(argv[2], float(argv[3]), argv[4], int(argv[5]), int(argv[6]), argv[7] if len(argv) > 7 else LB_USER_CUES)
    elif cmd in ("-V", "--version", "version"):
        print(__version__)
    else:
        print(__doc__)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
