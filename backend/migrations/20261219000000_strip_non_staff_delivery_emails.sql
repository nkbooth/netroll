-- On-close summaries now go only to a net's own staff: the verified, active
-- accounts that own it or were granted net control, logger or relay on any of
-- its sessions, live or closed. A participant grant is not a staff role.
-- Save refuses anyone else and send skips them, but lists saved before that
-- rule can still name strangers. This strips them once, keeping the survivors
-- in their order. A row left arming nothing stays; delivery reads it as off.
-- Only rows that lose an address get a new updated_at.
--
-- The eligibility predicate is repeated in DeliveryConfigRepo::eligible_recipients;
-- schema_strip_non_staff_delivery_emails holds the two together.
WITH eligible AS (
    SELECT staff.definition_id, a.email
      FROM (
          SELECT o.net_definition_id AS definition_id, o.account_id
            FROM net_definition_owners o
          UNION
          SELECT s.definition_id, r.account_id
            FROM net_session_roles r
            JOIN net_sessions s ON s.id = r.net_session_id
           WHERE r.role IN ('net-control', 'logger', 'relay')
      ) AS staff
      JOIN accounts a ON a.id = staff.account_id
     WHERE a.email_verified_at IS NOT NULL
       AND a.deleted_at IS NULL
       AND a.disabled_at IS NULL
)
UPDATE net_delivery_configs AS c
   SET delivery_emails = ARRAY(
           SELECT stored.email
             FROM unnest(c.delivery_emails) WITH ORDINALITY AS stored(email, position)
            WHERE EXISTS (
                      SELECT 1 FROM eligible e
                       WHERE e.definition_id = c.definition_id AND e.email = stored.email)
            ORDER BY stored.position),
       updated_at = now()
 WHERE EXISTS (
           SELECT 1
             FROM unnest(c.delivery_emails) AS stored(email)
            WHERE NOT EXISTS (
                      SELECT 1 FROM eligible e
                       WHERE e.definition_id = c.definition_id AND e.email = stored.email));
