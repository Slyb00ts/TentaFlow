-- The outcome of the company check process, written back when its case ends.
ALTER TABLE companies ADD COLUMN checking INTEGER NOT NULL DEFAULT 0;
ALTER TABLE companies ADD COLUMN verification TEXT;
ALTER TABLE companies ADD COLUMN credit_limit REAL;
ALTER TABLE companies ADD COLUMN payment_days INTEGER;
