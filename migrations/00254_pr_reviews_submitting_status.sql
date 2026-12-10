-- +goose Up
-- Allow transient 'submitting' status on pr_reviews so concurrent submit
-- requests can atomically claim a review before calling GitHub.
ALTER TABLE pr_reviews DROP CONSTRAINT IF EXISTS pr_reviews_status_check;
ALTER TABLE pr_reviews ADD CONSTRAINT pr_reviews_status_check
    CHECK (status IN ('draft', 'pending_approval', 'submitting', 'submitted', 'rejected'));

-- +goose Down
UPDATE pr_reviews SET status = 'draft' WHERE status = 'submitting';
ALTER TABLE pr_reviews DROP CONSTRAINT IF EXISTS pr_reviews_status_check;
ALTER TABLE pr_reviews ADD CONSTRAINT pr_reviews_status_check
    CHECK (status IN ('draft', 'pending_approval', 'submitted', 'rejected'));
