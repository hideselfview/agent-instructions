-- What builds left out of the diff a review run read (review/noise.rs), in
-- words; NULL when the diff was whole, and for a run that records none. The
-- column has no CHECK, so that it only adds to the schema (schema_adds.rs) and
-- install moves the stores while earlier builds run.
ALTER TABLE review_run ADD COLUMN left_out TEXT;
