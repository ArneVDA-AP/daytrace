#!/usr/bin/env python
"""Clean up timeline cards that the pre-fix window rewrite stored twice or over each other.

Background: before the fix in `commit_window_rewrite` (src-tauri/src/db.rs), a model card that
reached back before the 45-minute window was written next to the card that already covered that
time. The result: the same range on two or three live cards (mostly Idle), and cards that overlap
their neighbour by a minute or two. A day then summed to more than 24 hours.

This is a data migration, NOT part of the app's startup migrations: nothing runs it by itself.
It never prints card text, only ids, times and counts.

    python scripts/cleanup-duplicate-cards.py DB                 # dry run: counts per day, no change
    python scripts/cleanup-duplicate-cards.py DB --apply         # make a backup, then change

What --apply does (all inside one transaction, after a backup copy of the file next to it):
  1. Cards with exactly the same start and end: keep one, soft-delete the others (is_deleted = 1,
     the row stays and can be restored with `UPDATE ... SET is_deleted = 0 WHERE id = ...`).
     The kept card is a user-edited one if there is any, else the oldest idle-shortcut card (the
     app keeps those), else the newest (highest id).
     A user-edited card is never soft-deleted.
  2. Cards that still overlap their neighbour by at most 180 s (clock-rounding edges): the later
     card starts where the earlier one ends. A user-edited card is never changed; a card that
     would shrink below 60 s is left alone. A card that lies inside a longer one is never used to
     cut the longer one short (that would lose time), it is reported.
  3. Larger overlaps, and overlaps between cards that are not neighbours in start order, are
     only reported (a person decides on them).

SQLite takes a write lock for a moment while it runs (the timeout is 30 s). For zero risk, quit
Daytrace first; the backup copy is made either way.

The backup copy (`<db>.before-cleanup-<date>-<time>`) is a full copy of the timeline database,
with the titles and summaries of your cards. Daytrace never deletes it, and Settings > Storage
does not count it. Check the result, then delete the copy yourself.
"""
BACKUP_NOTE = (
    "The backup is a full copy of your timeline (titles and summaries). Daytrace does not delete it and "
    "Settings > Storage does not count it: check the result, then delete the backup file yourself."
)
import argparse
import datetime as dt
import shutil
import sqlite3
import sys

MAX_EDGE_OVERLAP = 180
MIN_PIECE = 60
DAY_START_HOUR = 4


def clock(ts):
    # Same text as fmt_clock in src-tauri/src/timeutil.rs ("%-I:%M %p").
    s = dt.datetime.fromtimestamp(ts).strftime("%I:%M %p")
    return s.lstrip("0")


def logical_day(ts):
    d = dt.datetime.fromtimestamp(ts)
    if d.hour < DAY_START_HOUR:
        d -= dt.timedelta(days=1)
    return d.strftime("%Y-%m-%d")


def edited(meta):
    return '"userEdited":' in (meta or "")


def idle_shortcut(meta):
    # The app treats a card with an "idle" marker as one it keeps (db.rs, commit_window_rewrite).
    return '"idle":' in (meta or "")


def plan(conn):
    rows = conn.execute(
        "SELECT id, start_ts, end_ts, metadata FROM timeline_cards "
        "WHERE is_deleted = 0 AND category != 'System' ORDER BY start_ts, id"
    ).fetchall()
    delete, trim, left = [], [], []

    groups = {}
    for r in rows:
        groups.setdefault((r[1], r[2]), []).append(r)
    kept = []
    for group in groups.values():
        if len(group) > 1:
            idle = [r for r in group if idle_shortcut(r[3])]
            keepers = [r for r in group if edited(r[3])] or ([min(idle, key=lambda r: r[0])] if idle else [max(group, key=lambda r: r[0])])
            delete += [r[0] for r in group if r not in keepers and not edited(r[3])]
            kept += keepers
        else:
            kept.append(group[0])

    kept.sort(key=lambda r: (r[1], r[0]))
    # id -> [start, end]; trims are applied to this copy so a chain of edges is consistent.
    cur = {r[0]: [r[1], r[2], r[3]] for r in kept}
    order = [r[0] for r in kept]
    # Cards before the current one whose end is still after the current start (all of them
    # overlap it). Only the previous card in start order is trimmed; any other overlap is reported.
    active = []
    for j, b_id in enumerate(order):
        b = cur[b_id]
        active = [a_id for a_id in active if cur[a_id][1] > b[0]]
        for a_id in active:
            a = cur[a_id]
            overlap = a[1] - b[0]
            if a_id != order[j - 1]:
                left.append((a_id, b_id, overlap))
            elif overlap <= MAX_EDGE_OVERLAP and not edited(b[2]) and b[1] - a[1] >= MIN_PIECE:
                b[0] = a[1]
                trim.append((b_id, "start", a[1]))
            elif overlap <= MAX_EDGE_OVERLAP and not edited(a[2]) and b[1] >= a[1] and b[0] - a[0] >= MIN_PIECE:
                # Only when b reaches at least to a's end: cutting a short must not drop time
                # that no other card covers.
                a[1] = b[0]
                trim.append((a_id, "end", b[0]))
            else:
                left.append((a_id, b_id, overlap))
        active.append(b_id)
    return delete, trim, left


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("db")
    ap.add_argument("--apply", action="store_true", help="change the database (a backup copy is made first)")
    args = ap.parse_args()

    conn = sqlite3.connect(args.db, timeout=30)
    delete, trim, left = plan(conn)
    day_of = dict(conn.execute("SELECT id, day FROM timeline_cards").fetchall())
    per_day = {}
    for i in delete:
        per_day.setdefault(day_of[i], [0, 0, 0])[0] += 1
    for i, _, _ in trim:
        per_day.setdefault(day_of[i], [0, 0, 0])[1] += 1
    for a, _, _ in left:
        per_day.setdefault(day_of[a], [0, 0, 0])[2] += 1
    print("day         soft-delete  trim-edge  left-alone")
    for day in sorted(per_day):
        d, t, l = per_day[day]
        print(f"{day}  {d:11d}  {t:9d}  {l:10d}")
    print(f"total: {len(delete)} soft-delete, {len(trim)} trim, {len(left)} left alone")
    if not args.apply:
        print("dry run: nothing changed (add --apply to change)")
        conn.close()
        return 0

    backup = args.db + ".before-cleanup-" + dt.datetime.now().strftime("%Y%m%d-%H%M%S")
    src = sqlite3.connect(args.db)
    dst = sqlite3.connect(backup)
    src.backup(dst)
    dst.close()
    src.close()
    print("backup:", backup)
    print(BACKUP_NOTE)

    with conn:
        for i in delete:
            conn.execute("UPDATE timeline_cards SET is_deleted = 1 WHERE id = ? AND is_deleted = 0", (i,))
        for i, which, ts in trim:
            if which == "start":
                conn.execute(
                    "UPDATE timeline_cards SET start_ts = ?, start = ?, day = ? WHERE id = ?",
                    (ts, clock(ts), logical_day(ts), i),
                )
            else:
                conn.execute("UPDATE timeline_cards SET end_ts = ?, end = ? WHERE id = ?", (ts, clock(ts), i))
    conn.close()
    print("done")
    return 0


if __name__ == "__main__":
    sys.exit(main())
