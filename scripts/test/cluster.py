"""Disposable Docker database and local v8-runner cluster for the RAC smoke test."""
import argparse
import json
import os
from pathlib import Path
import re
import secrets
import subprocess
import tempfile
import time
from contextlib import contextmanager

import psycopg

PLATFORM = "8.3.27.2074"
BUILD = "17.11-1.bookworm"
PACKAGE = "postgrespro-1c-17-server"
HOST = "127.0.0.1"
SYSTEM_ID = "SELECT system_identifier FROM pg_control_system()"
HASHES = {
    "client": "cc48925e415dd62f00a7564f65088ecc95c020e914c67832b4f50fd2bf3b33bd",
    "contrib": "24573706e2c0cd3aff7ecd422008dacffa6c4ee58598f01582c2036aaf0db6bc",
    "libs": "92d670f25d7b28be79c8eed8c43bc1ea80e24b9bed072e9d2bef438ec261435b",
    "server": "de87257160fa8a212bd91cf5649c3af2eb310741ddd4a461e523bcf4f3e0c8fe",
}


def docker(*args, **kwargs):
    return subprocess.check_output(["docker", *args], text=True, **kwargs).strip()


def build():
    url = "https://repo.postgrespro.ru/1c-17/debian/pool/main/p/postgrespro-1c-17/"
    packages = []
    for part, digest in HASHES.items():
        name = f"postgrespro-1c-17-{part}_{BUILD}_amd64.deb"
        packages.append(f"ADD --checksum=sha256:{digest} {url}{name} /tmp/{name}")
    recipe = Path(__file__).with_suffix(".Dockerfile").read_text(encoding="utf8")
    return docker("build", "-q", "-", input=recipe.replace("# PACKAGES", "\n".join(packages)))


@contextmanager
def container(image, password):
    name = "v8test-" + secrets.token_hex(10)
    cid = docker("create", "--name", name, "-p", HOST + "::5432",
                 "-e", "POSTGRES_PASSWORD", image,
                 env=dict(os.environ, POSTGRES_PASSWORD=password))
    try:
        docker("start", cid)
        port = int(docker("port", cid, "5432/tcp").split(":")[-1])
        for _ in range(60):
            try:
                with connect(port, password):
                    break
            except psycopg.OperationalError:
                time.sleep(0.5)
        else:
            raise RuntimeError("PostgreSQL did not start")
        yield cid, port
    finally:
        docker("rm", "-fv", cid)


def connect(port, password, db="postgres"):
    return psycopg.connect(host=HOST, hostaddr=HOST, port=port, user="postgres",
                           password=password, dbname=db, connect_timeout=3, autocommit=True)


def preflight(cid, port, password):
    def inside(*args):
        return docker("exec", "-u", "postgres", cid, *args)

    exe = inside("readlink", "/proc/1/exe")
    owner = inside("dpkg-query", "-S", exe).split(":")[0]
    actual = inside("dpkg-query", "-W", "-f=${Package} ${Version}", owner)
    expected = f"{PACKAGE} {BUILD}"
    if actual != expected:
        raise RuntimeError(f"Expected {expected}, got {actual}")
    bindings = docker("port", cid, "5432/tcp").splitlines()
    if not {f"{HOST}:{port}", f"0.0.0.0:{port}"}.intersection(bindings):
        raise RuntimeError(f"{HOST}:{port} is not published by {cid} ({actual}): {bindings}")

    # Ignore libpq settings such as PGHOST inside an existing container.
    local = inside("env", "-i", "/opt/pgpro/1c-17/bin/psql",
                   "-XAt", "-U", "postgres", "-c", SYSTEM_ID)
    with connect(port, password) as admin:
        remote = admin.execute(SYSTEM_ID).fetchone()[0]
        if str(remote) != local:
            raise RuntimeError(f"{HOST}:{port}: expected {expected} ({local}), got "
                               f"{admin.execute('SELECT version()').fetchone()[0]} ({remote})")
        probe = "probe_" + secrets.token_hex(12)
        admin.execute(f"CREATE DATABASE {probe} TEMPLATE template0")
        try:
            with connect(port, password, probe) as db:
                db.execute("CREATE EXTENSION mchar")
        finally:
            admin.execute(f"DROP DATABASE {probe} WITH (FORCE)")
    print(f"{HOST}:{port} {expected} mchar OK", flush=True)
    return remote


@contextmanager
def cleanup_database(port, password, server_id, name):
    try:
        yield
    finally:
        # A connection opened before cluster start can expire during the live run.
        with connect(port, password) as admin:
            actual = admin.execute(SYSTEM_ID).fetchone()[0]
            if actual != server_id:
                raise RuntimeError(f"Refusing to drop {name} at {HOST}:{port}: "
                                   f"expected server {server_id}, got {actual}")
            admin.execute(f"DROP DATABASE IF EXISTS {name} WITH (FORCE)")


def live(runner, bin_dir, port, password, server_id):
    runner = runner.resolve()
    bin_dir = bin_dir.resolve()
    if not (bin_dir / "rac.exe").is_file():
        raise RuntimeError(f"Expected 1C server {PLATFORM}: missing {bin_dir / 'rac.exe'}")
    versions = subprocess.check_output([
        "powershell.exe", "-NoProfile", "-Command",
        "foreach ($app in 'rac','ras','ragent','rmngr','rphost') { "
        "(Get-Item -LiteralPath (Join-Path $env:V8_BIN ($app + '.exe')) "
        "-ErrorAction Stop).VersionInfo.FileVersion }"
    ], env=dict(os.environ, V8_BIN=str(bin_dir)), text=True).splitlines()
    if versions != [PLATFORM] * 5:
        raise RuntimeError(f"Expected 1C {PLATFORM}, got {versions}")
    rac = bin_dir / "rac.exe"
    name = "smoke_" + secrets.token_hex(12)
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        (root / "src").mkdir()
        (root / "v8project.yaml").write_text(
            "workPath: work\nformat: DESIGNER\nsource-set:\n"
            "  - name: main\n    type: CONFIGURATION\n    path: src\n", encoding="utf8")
        (root / "v8project.local.yaml").write_text(json.dumps({
            "tools": {"platform": {"path": str(bin_dir), "version": PLATFORM, "strict": True}},
            "infobases": {"origin": {"cluster": {"managed": {"name": name}}}},
        }), encoding="utf8")

        def cluster(action):
            env = os.environ.copy()
            env.pop("V8TR_CONFIG", None)
            result = subprocess.run([runner, "--json-message", "cluster", action],
                                    cwd=root, env=env, stdout=subprocess.PIPE)
            if result.returncode:
                raise RuntimeError(result.stdout.decode())
            return json.loads(result.stdout)["data"]

        with cleanup_database(port, password, server_id, name):
            try:
                ras = cluster("start")["ras"]
                listing = subprocess.check_output([rac, "cluster", "list", ras])
                uuid = re.search(rb"(?m)^cluster\s*:\s*([0-9a-fA-F-]{36})", listing)
                if not uuid:
                    raise RuntimeError("RAC did not return the cluster UUID")
                result = subprocess.run([
                    rac, "infobase", "create", "--create-database",
                    "--cluster=" + uuid[1].decode(), "--name=" + name,
                    "--dbms=PostgreSQL", f"--db-server={HOST} port={port}",
                    "--db-name=" + name, "--db-user=postgres", "--db-pwd=" + password,
                    "--locale=ru", "--scheduled-jobs-deny=on", ras])
                print(f"rac infobase create --create-database: {result.returncode}")
                if result.returncode:
                    raise RuntimeError("RAC create failed")
                with connect(port, password, name):
                    print(f"{name} OK")
            finally:
                cluster("stop")


def run(cid, port, password, args):
    server_id = preflight(cid, port, password)
    if not args.check_only:
        live(args.runner, args.bin, port, password, server_id)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--container")
    parser.add_argument("--port", type=int)
    parser.add_argument("--check-only", action="store_true")
    parser.add_argument("--runner", type=Path, default=Path("target/debug/v8-runner.exe"))
    parser.add_argument("--bin", type=Path,
                        default=Path("C:/Program Files/1cv8", PLATFORM, "bin"))
    args = parser.parse_args()
    if bool(args.container) != (args.port is not None):
        parser.error("use --container and --port together")
    if args.container:
        password = os.getenv("PGPASSWORD")
        if not password:
            parser.error("set PGPASSWORD for the test container")
        run(args.container, args.port, password, args)
    else:
        password = secrets.token_hex(24)
        with container(build(), password) as (cid, port):
            run(cid, port, password, args)


if __name__ == "__main__":
    try:
        main()
    except (RuntimeError, psycopg.Error, OSError, subprocess.CalledProcessError) as exc:
        raise SystemExit(str(exc)) from exc
