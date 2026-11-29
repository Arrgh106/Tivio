-- Sign-ins for the demo accounts of scripts/screenshots/seed-demo.sql in the
-- developer container (aio/dev/run.sh); run after seed-demo.sql, as
-- supabase_admin. seed-demo.sql only creates the auth.users rows (the
-- screenshot setup uses a GoTrue stand-in that accepts any password); the
-- real GoTrue of the container needs a password hash, empty token columns
-- (GoTrue cannot read NULL there) and an e-mail identity.
--
-- Every demo account gets the password tivio-demo. Made-up data only: this
-- file never runs against a real installation (run.sh seeds its own fresh
-- volume once).

BEGIN;

UPDATE auth.users
SET instance_id = '00000000-0000-0000-0000-000000000000',
    encrypted_password = extensions.crypt('tivio-demo', extensions.gen_salt('bf')),
    confirmation_token = '',
    recovery_token = '',
    email_change_token_new = '',
    email_change_token_current = '',
    email_change = '',
    phone_change = '',
    phone_change_token = '',
    reauthentication_token = '',
    raw_app_meta_data = '{"provider":"email","providers":["email"]}',
    raw_user_meta_data = '{}',
    updated_at = now()
WHERE email LIKE '%@example.com';

INSERT INTO auth.identities (provider_id, user_id, identity_data, provider, last_sign_in_at, created_at, updated_at)
SELECT id::text, id,
       jsonb_build_object('sub', id::text, 'email', email, 'email_verified', true),
       'email', now(), created_at, now()
FROM auth.users
WHERE email LIKE '%@example.com'
ON CONFLICT DO NOTHING;

COMMIT;
