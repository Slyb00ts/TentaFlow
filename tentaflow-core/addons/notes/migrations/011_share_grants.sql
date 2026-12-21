-- ============ File: 011_share_grants.sql - Bind Core reader grants to replicated share rows. ============

-- Historical shares have no attestation and cannot grant shared index access.
ALTER TABLE note_shares ADD COLUMN "grant" BLOB CHECK (revoked = 0 OR "grant" IS NULL);

-- A later regrant can arrive before the intermediate revoke on a replica.
CREATE TRIGGER note_shares_feed_grant AFTER UPDATE OF "grant", share_ms, created_by ON note_shares
WHEN old.revoked = 0 AND new.revoked = 0 AND old.access IS new.access
 AND (old."grant" IS NOT new."grant" OR old.share_ms IS NOT new.share_ms
      OR old.created_by IS NOT new.created_by)
BEGIN
  UPDATE note_feed_clock SET seq = seq + 1 WHERE id = 1;
  UPDATE notes SET feed_seq = (SELECT seq FROM note_feed_clock WHERE id = 1)
   WHERE id = new.note_id;
END;
