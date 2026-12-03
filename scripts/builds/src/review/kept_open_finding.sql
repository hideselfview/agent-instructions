-- The lookup of the calls that kept a finding open, which the primary key of
-- review_kept_open, led by the call, cannot answer.
CREATE INDEX review_kept_open_finding ON review_kept_open (finding_id);
