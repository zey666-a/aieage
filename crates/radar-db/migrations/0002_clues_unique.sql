-- A clue is identified by its normalised key inside a run. The index in
-- 0001 was not unique, so two agents publishing the same clue could create
-- two rows (and two derived tasks for the same work).
CREATE UNIQUE INDEX IF NOT EXISTS clues_uniq_key_run ON clues(clue_key, run_id);
DROP INDEX IF EXISTS clues_key_run;
