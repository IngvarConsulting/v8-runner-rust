import argparse
import secrets
import subprocess
import time
import unittest
from unittest.mock import ANY, patch

import cluster


class ClusterTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.image = cluster.build()

    def test_cleanup_after_idle_timeout_and_server_change(self):
        password = secrets.token_hex(24)
        with cluster.container(self.image, password) as (cid, port):
            server_id = cluster.preflight(cid, port, password)
            with cluster.connect(port, password) as control:
                self.assertEqual(server_id, control.execute(cluster.SYSTEM_ID).fetchone()[0])
                control.execute("ALTER ROLE postgres SET idle_session_timeout = '500ms'")
                control.execute("CREATE DATABASE smoke_timeout")
                with self.assertRaisesRegex(RuntimeError, "Refusing to drop"):
                    with cluster.cleanup_database(port, password, server_id + 1, "smoke_timeout"):
                        pass
                check = "SELECT 1 FROM pg_database WHERE datname = 'smoke_timeout'"
                self.assertIsNotNone(control.execute(check).fetchone())
                with cluster.cleanup_database(port, password, server_id, "smoke_timeout"):
                    with self.assertRaises(cluster.psycopg.errors.IdleSessionTimeout):
                        with cluster.connect(port, password) as idle:
                            time.sleep(1)
                            idle.execute("SELECT 1")
                self.assertIsNone(control.execute(check).fetchone())

    def test_failed_start_removes_created_container(self):
        docker = cluster.docker
        created = []

        def missing_command(action, *args, **kwargs):
            if action == "create":
                cid = docker(action, *args, "/missing-cluster-command", **kwargs)
                created.append(cid)
                return cid
            return docker(action, *args, **kwargs)

        with patch("cluster.docker", missing_command):
            with self.assertRaises(subprocess.CalledProcessError) as failure:
                with cluster.container(self.image, secrets.token_hex(24)):
                    self.fail("unexpected start")
        self.assertEqual(failure.exception.cmd[1], "start")
        self.assertEqual(len(created), 1)
        self.assertFalse(docker("ps", "-aq", "--filter", f"id={created[0]}"))

    @patch("cluster.live")
    def test_inherited_pghost_cannot_redirect_local_check(self, live):
        password = secrets.token_hex(24)
        args = argparse.Namespace(check_only=False, runner=None, bin=None)
        docker = cluster.docker
        with cluster.container(self.image, password) as (other, wrong_port):
            address = docker("inspect", "--format",
                             "{{.NetworkSettings.Networks.bridge.IPAddress}}", other)
            self.assertTrue(address)

            def redirected(action, *params, **kwargs):
                if action == "create":
                    kwargs["env"]["PGPASSWORD"] = password
                    params = ("-e", f"PGHOST={address}", "-e", "PGPASSWORD", *params)
                return docker(action, *params, **kwargs)

            with patch("cluster.docker", redirected):
                with cluster.container(self.image, password) as (cid, port):
                    with self.assertRaisesRegex(RuntimeError, "not published"):
                        cluster.run(cid, wrong_port, password, args)
                    live.assert_not_called()
                    cluster.run(cid, port, password, args)
                    live.assert_called_once_with(None, None, port, password, ANY)

    @patch("cluster.live")
    def test_preflight(self, live):
        password = secrets.token_hex(24)
        args = argparse.Namespace(check_only=False, runner=None, bin=None)
        with cluster.container(self.image, password) as (cid, port):
            with cluster.container("postgres:17.11", password) as (plain, other):
                with self.assertRaisesRegex(RuntimeError, "got postgresql-17 "):
                    cluster.run(plain, other, password, args)
                with patch.object(cluster, "BUILD", "17.10-1.bookworm"):
                    with self.assertRaisesRegex(RuntimeError, "17.10.*got .*17.11"):
                        cluster.run(cid, port, password, args)
                with self.assertRaisesRegex(RuntimeError, "not published"):
                    cluster.run(cid, other, password, args)
            live.assert_not_called()
            cluster.run(cid, port, password, args)
            live.assert_called_once_with(None, None, port, password, ANY)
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
