((lease_expires_at = 0 AND claimed_at = 0) OR lease_expires_at > CAST(strftime('%s','now') AS INTEGER))
