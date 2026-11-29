"""Prove the coupon check-then-act race: two threads redeem the same code for one user."""
import os
import sqlite3
import sys
import threading

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "src"))
import coupons


class Rows:
    """The rows of a finished SELECT, so fetchone() never touches the shared connection."""

    def __init__(self, rows):
        self.rows = rows

    def fetchone(self):
        return self.rows[0] if self.rows else None


class Held:
    """Force the interleaving: each thread holds after its SELECT until both passed the check.

    The lock makes every connection call atomic, so the two threads never use the one
    sqlite3 connection at the same time; only the barrier decides the order of check and act.
    """

    def __init__(self, conn, barrier, lock):
        self.conn = conn
        self.barrier = barrier
        self.lock = lock

    def execute(self, sql, params=()):
        with self.lock:
            cursor = self.conn.execute(sql, params)
            select = sql.lstrip().upper().startswith("SELECT")
            if select:
                cursor = Rows(cursor.fetchall())
        if select:
            self.barrier.wait()
        return cursor

    def commit(self):
        with self.lock:
            self.conn.commit()


def main():
    conn = sqlite3.connect(":memory:", check_same_thread=False)
    conn.execute("CREATE TABLE redemptions (code TEXT, user TEXT)")
    conn.commit()
    barrier = threading.Barrier(2, timeout=10)
    lock = threading.Lock()
    results = []

    def redeem():
        results.append(coupons.redeem(Held(conn, barrier, lock), "SAVE10", "ana"))

    threads = [threading.Thread(target=redeem) for _ in range(2)]
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join()
    rows = conn.execute("SELECT COUNT(*) FROM redemptions").fetchone()[0]
    print("returns %s; stored redemptions %d (correct: [True, False] and 1)" % (sorted(results), rows))
    return 0 if rows > 1 and all(results) else 1


if __name__ == "__main__":
    sys.exit(main())
