"""An idle kept-alive connection must not live for ever (Library Link 0.6.1)."""
import os
import socket
import sys
import threading
import time
import unittest
from unittest import mock

sys.dont_write_bytecode = True      # never leave a __pycache__ inside the helper folder: it is a bundle of plain files
sys.path.insert(0, os.path.join(os.path.dirname(__file__), "..", "..", "crates", "stagepilot-playback", "assets", "playback-helper"))
import playback_library as pl  # noqa: E402


class IdleConnections(unittest.TestCase):
    def test_a_connection_that_says_nothing_is_closed(self):
        with mock.patch.object(pl.Handler, "timeout", 0.4):
            server = pl.Server(("127.0.0.1", 0), pl.Handler)
            threading.Thread(target=server.serve_forever, daemon=True).start()
            try:
                quiet = socket.create_connection(server.server_address, timeout=5)
                started = time.time()
                # The server closes its end: recv returns b"" (never blocks for the 5 s of this client's own timeout).
                self.assertEqual(quiet.recv(10), b"")
                self.assertLess(time.time() - started, 3.0)
                quiet.close()
            finally:
                server.shutdown()
                server.server_close()

    def test_the_real_timeout_is_a_minute(self):
        self.assertEqual(pl.Handler.timeout, 60.0)


if __name__ == "__main__":
    unittest.main()
