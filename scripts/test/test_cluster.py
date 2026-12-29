import argparse
import secrets
import unittest
from unittest.mock import patch

import cluster


class ClusterTest(unittest.TestCase):
    @patch("cluster.live")
    def test_preflight(self, live):
        password = secrets.token_hex(24)
        args = argparse.Namespace(check_only=False, runner=None, bin=None)
        with cluster.container(cluster.build(), password) as (cid, port):
            with cluster.container("postgres:17.11", password) as (plain, other):
                with self.assertRaisesRegex(RuntimeError, "got postgresql-17 "):
                    cluster.run(plain, other, password, args)
                with patch.object(cluster, "BUILD", "17.10-1.bookworm"):
                    with self.assertRaisesRegex(RuntimeError, "17.10.*got .*17.11"):
                        cluster.run(cid, port, password, args)
                with self.assertRaisesRegex(RuntimeError, "got PostgreSQL"):
                    cluster.run(cid, other, password, args)
            live.assert_not_called()
            cluster.run(cid, port, password, args)
            live.assert_called_once_with(None, None, port, password)
            cluster.docker("exec", "-u", "0", cid, "mv",
                           "/opt/pgpro/1c-17/share/extension/mchar.control", "/tmp/")
            with self.assertRaisesRegex(cluster.psycopg.Error, "mchar"):
                cluster.run(cid, port, password, args)
            self.assertEqual(live.call_count, 1)
            with cluster.connect(port, password) as admin:
                self.assertEqual(admin.execute(
                    "SELECT datname FROM pg_database WHERE datname LIKE 'probe_%'"
                ).fetchall(), [])


if __name__ == "__main__":
    unittest.main()
