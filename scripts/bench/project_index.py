"""Transactional source fingerprints for the single-writer exchange simulator."""
from contextlib import contextmanager
import json
import os
from pathlib import Path
import sqlite3
from time import perf_counter

if os.name == "nt":
    import ctypes
    import msvcrt
    from ctypes import wintypes

    class BasicInfo(ctypes.Structure):
        _fields_ = [(name, ctypes.c_longlong) for name in ("created", "access", "write", "change")] + [
            ("attributes", wintypes.DWORD)]

    get_info = ctypes.windll.kernel32.GetFileInformationByHandleEx
    get_info.argtypes = [wintypes.HANDLE, ctypes.c_int, ctypes.c_void_p, wintypes.DWORD]
    get_info.restype = wintypes.BOOL


def change_time(stream):
    """Windows st_ctime may be creation time. Only use native metadata-change time."""
    if os.name == "nt":
        info = BasicInfo()
        if get_info(msvcrt.get_osfhandle(stream.fileno()), 0, ctypes.byref(info), ctypes.sizeof(info)):
            return info.change
        return None
    return os.fstat(stream.fileno()).st_ctime_ns


class ProjectIndex:
    """One transaction per request. A NULL digest denotes a directory."""

    def __init__(self, path, metrics):
        self.path = path
        self.metrics = metrics
        metrics.update(open_s=0., read_s=0., update_s=0., materialize_s=0., close_s=0.,
                       rows_read=0, rows_written=0, materialized=0)

    @contextmanager
    def timed(self, phase):
        start = perf_counter()
        try:
            yield
        finally:
            self.metrics[phase] += perf_counter() - start

    @contextmanager
    def transaction(self):
        with self.timed("open_s"):
            self.db = sqlite3.connect(self.path, isolation_level=None)
        try:
            with self.timed("open_s"):
                self.db.execute("BEGIN IMMEDIATE")
                self.db.execute("CREATE TABLE IF NOT EXISTS state (id INTEGER PRIMARY KEY, data TEXT NOT NULL)")
                self.db.execute("CREATE TABLE IF NOT EXISTS entries "
                                "(name TEXT PRIMARY KEY, digest BLOB, tag TEXT NOT NULL) WITHOUT ROWID")
            with self.timed("read_s"):
                row = self.db.execute("SELECT data FROM state WHERE id=1").fetchone()
                self.state = json.loads(row[0]) if row else {}
                initial = self.state.copy()
            yield self
            phase = "update_s" if initial != self.state or self.db.total_changes else "read_s"
            with self.timed(phase):
                if initial != self.state:
                    self.db.execute("INSERT OR REPLACE INTO state VALUES(1,?)", (json.dumps(self.state),))
                self.db.commit()
        finally:
            with self.timed("close_s"):
                self.db.close()  # also rolls back on any failure before commit

    def get(self, name):
        with self.timed("read_s"):
            row = self.db.execute("SELECT digest, tag FROM entries WHERE name=?", (name,)).fetchone()
            if row is None:
                return None
            self.metrics["rows_read"] += 1
            return row[0], tuple(json.loads(row[1]))

    def branch(self, name):
        """Read just this entry and its descendants, using binary path boundaries."""
        with self.timed("read_s"):
            if name == ".":
                old = self.db.execute("SELECT name,digest,tag FROM entries")
            else:
                old = self.db.execute("SELECT name,digest,tag FROM entries "
                                      "WHERE name=? OR (name>=? AND name<?)", (name, name + "/", name + "0"))
            before = {key: (digest, tuple(json.loads(tag))) for key, digest, tag in old}
            self.metrics["rows_read"] += len(before)
            return before

    def replace(self, before, rows):
        with self.timed("update_s"):
            removed = before.keys() - rows.keys()
            changed = [(key, digest, json.dumps(tag)) for key, (digest, tag) in rows.items()
                       if before.get(key) != (digest, tag)]
            if removed:
                self.db.executemany("DELETE FROM entries WHERE name=?", ((key,) for key in removed))
            if changed:
                self.db.executemany("INSERT OR REPLACE INTO entries VALUES(?,?,?)", changed)
            self.metrics["rows_written"] += len(removed) + len(changed)

    def tree(self):
        """Only full comparison and test oracles need all paths in Python."""
        with self.timed("materialize_s"):
            files, directories = {}, {}
            for name, digest, tag in self.db.execute("SELECT name,digest,tag FROM entries"):
                if digest is None:
                    directories[Path(name)] = tuple(json.loads(tag))
                else:
                    files[name] = digest
            self.metrics["materialized"] = len(files) + len(directories)
            return files, directories
