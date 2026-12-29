"""Seed both client suites' disposable databases with pre-casefold accounts."""

import hashlib
import sqlite3
import sys
from pathlib import Path

with sqlite3.connect(f"{Path(sys.argv[1]).as_uri()}?mode=rw", uri=True) as db:
    for identity, name in [("Alex", "River"), ("alex", "Brook")]:
        password = hashlib.sha256(f"{identity}-password".encode()).hexdigest()
        user = db.execute(
            "INSERT INTO users (identity, name, password, last_login_at, created_at) VALUES (?, ?, ?, 1, 1)",
            (identity, name, password),
        )
        db.execute(
            "INSERT INTO user_roles (user_id, role_id, created_at) SELECT ?, id, 1 FROM roles WHERE is_default = 1",
            (user.lastrowid,),
        )
