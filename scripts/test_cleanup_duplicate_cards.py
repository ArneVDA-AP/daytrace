"""Synthetic-fixture test of scripts/cleanup-duplicate-cards.py (python -m unittest in scripts/)."""
import importlib.util
import os
import sqlite3
import tempfile
import unittest

spec = importlib.util.spec_from_file_location("cleanup", os.path.join(os.path.dirname(__file__), "cleanup-duplicate-cards.py"))
cleanup = importlib.util.module_from_spec(spec)
spec.loader.exec_module(cleanup)

T0 = 1_800_000_000 // 60 * 60


def db_with(cards):
    conn = sqlite3.connect(":memory:")
    conn.execute(
        "CREATE TABLE timeline_cards (id INTEGER PRIMARY KEY, start TEXT, end TEXT, start_ts INTEGER, end_ts INTEGER,"
        " day TEXT, title TEXT, category TEXT, metadata TEXT, is_deleted INTEGER DEFAULT 0)"
    )
    for i, (s, e, cat, meta) in enumerate(cards, 1):
        conn.execute(
            "INSERT INTO timeline_cards (id, start, end, start_ts, end_ts, day, title, category, metadata) VALUES (?,?,?,?,?,?,?,?,?)",
            (i, "", "", T0 + s, T0 + e, "d", "t", cat, meta),
        )
    return conn


class Cleanup(unittest.TestCase):
    def test_exact_duplicates_keep_the_newest(self):
        conn = db_with([(0, 600, "Idle", "{}"), (0, 600, "Idle", "{}"), (0, 600, "Idle", "{}")])
        delete, trim, left = cleanup.plan(conn)
        self.assertEqual(sorted(delete), [1, 2])
        self.assertEqual((trim, left), ([], []))

    def test_edited_card_is_kept_over_a_newer_copy(self):
        conn = db_with([(0, 600, "Work", '{"userEdited":{}}'), (0, 600, "Work", "{}")])
        delete, _, _ = cleanup.plan(conn)
        self.assertEqual(delete, [2])

    def test_small_overlap_is_trimmed_large_is_reported(self):
        conn = db_with([(0, 1140, "Work", "{}"), (1080, 2400, "Work", "{}"), (2000, 3000, "Work", "{}")])
        delete, trim, left = cleanup.plan(conn)
        self.assertEqual(delete, [])
        self.assertEqual(trim, [(2, "start", T0 + 1140)])
        self.assertEqual([(a, b) for a, b, _ in left], [(2, 3)])

    def test_a_card_inside_the_end_of_a_longer_one_does_not_cut_it_short(self):
        conn = db_with([(0, 1000, "Work", "{}"), (900, 950, "Work", "{}")])
        delete, trim, left = cleanup.plan(conn)
        self.assertEqual((delete, trim), ([], []))
        self.assertEqual(left, [(1, 2, 100)])

    def test_a_trim_never_loses_covered_time(self):
        conn = db_with([(0, 1000, "Work", "{}"), (900, 1100, "Work", "{}"), (1090, 1500, "Work", "{}")])
        _, trim, _ = cleanup.plan(conn)
        covered = {(0, 1000), (900, 1100), (1090, 1500)}
        starts = {i: T0 + s for i, (s, _) in enumerate(sorted(covered), 1)}
        ends = {i: T0 + e for i, (_, e) in enumerate(sorted(covered), 1)}
        for i, which, ts in trim:
            (starts if which == "start" else ends)[i] = ts
        # The union of the cards after the trims is still 0..1500.
        spans = sorted((starts[i], ends[i]) for i in starts)
        reach = spans[0][1]
        for s0, e0 in spans[1:]:
            self.assertLessEqual(s0, reach)
            reach = max(reach, e0)
        self.assertEqual((spans[0][0], reach), (T0, T0 + 1500))

    def test_trimming_the_end_of_the_earlier_card_never_loses_covered_time(self):
        # (0, 1000) and (900, 1030): the later card reaches past the earlier one, but its own piece
        # after the earlier end is under 60 s, so the earlier card is cut short (third branch).
        conn = db_with([(0, 1000, "Work", "{}"), (900, 1030, "Work", "{}")])
        delete, trim, left = cleanup.plan(conn)
        self.assertEqual((delete, left), ([], []))
        self.assertEqual(trim, [(1, "end", T0 + 900)])
        # The union of the two cards after the trim is still 0..1030.
        self.assertEqual((T0, T0 + 900), (T0, trim[0][2]))
        # When the later card ends before the earlier one, cutting the earlier card would lose
        # 950..1000: nothing is trimmed (the guard `b[1] >= a[1]`).
        conn = db_with([(0, 1000, "Work", "{}"), (900, 950, "Work", "{}")])
        self.assertEqual(cleanup.plan(conn)[1], [])

    def test_duplicates_keep_the_older_idle_shortcut_card(self):
        conn = db_with([(0, 600, "Idle", '{"idle":true}'), (0, 600, "Idle", "{}"), (0, 600, "Idle", '{"idle":true}')])
        delete, _, _ = cleanup.plan(conn)
        self.assertEqual(sorted(delete), [2, 3])

    def test_overlap_between_cards_that_are_not_neighbours_is_reported(self):
        conn = db_with([(0, 1000, "Work", "{}"), (100, 200, "Work", "{}"), (900, 1100, "Work", "{}")])
        _, _, left = cleanup.plan(conn)
        self.assertIn((1, 3, 100), left)
        self.assertIn((1, 2, 900), left)

    def test_apply_on_a_synthetic_file_database(self):
        import contextlib
        import glob
        import io
        import sys
        with tempfile.TemporaryDirectory() as d:
            path = os.path.join(d, "synthetic.sqlite")
            src = db_with([(0, 600, "Idle", "{}"), (0, 600, "Idle", "{}"), (3600, 4800, "Work", "{}"), (4740, 6000, "Work", "{}")])
            src.commit()
            file_db = sqlite3.connect(path)
            src.backup(file_db)
            file_db.close()
            argv = sys.argv
            sys.argv = ["cleanup", path, "--apply"]
            try:
                printed = io.StringIO()
                with contextlib.redirect_stdout(printed):
                    self.assertEqual(cleanup.main(), 0)
            finally:
                sys.argv = argv
            # The user is told that the backup stays and holds the timeline data.
            self.assertIn("delete the backup file yourself", printed.getvalue())
            self.assertNotIn("synthetic card text", printed.getvalue())
            self.assertEqual(len(glob.glob(path + ".before-cleanup-*")), 1)
            conn = sqlite3.connect(path)
            live = conn.execute("SELECT id, start_ts, end_ts FROM timeline_cards WHERE is_deleted = 0 ORDER BY id").fetchall()
            self.assertEqual(live, [(2, T0, T0 + 600), (3, T0 + 3600, T0 + 4800), (4, T0 + 4800, T0 + 6000)])
            conn.close()

    def test_clean_day_changes_nothing(self):
        conn = db_with([(0, 600, "Work", "{}"), (600, 900, "Idle", "{}")])
        self.assertEqual(cleanup.plan(conn), ([], [], []))


if __name__ == "__main__":
    unittest.main()
