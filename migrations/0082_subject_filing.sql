INSERT OR IGNORE INTO config (key, value, source)
VALUES
    ('subject_high_match_max_distance', '0.30',
     'seed 0082 — #509: maximum cosine distance for a high-confidence subject centroid match'),
    ('subject_high_match_min_margin', '0.05',
     'seed 0082 — #509: minimum top-1/top-2 cosine distance margin for a high-confidence subject match');
