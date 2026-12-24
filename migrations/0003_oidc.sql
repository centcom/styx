ALTER TABLE publish_in_progress ADD COLUMN oidc_run_id TEXT;
ALTER TABLE publish_in_progress ADD COLUMN oidc_run_attempt TEXT;
ALTER TABLE publish_in_progress ADD COLUMN oidc_claims TEXT;
ALTER TABLE fork_version ADD COLUMN publisher TEXT;
