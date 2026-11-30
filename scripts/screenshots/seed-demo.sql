-- Demo data for the README and docs screenshots (scripts/screenshots/README.md).
-- Run as superuser (supabase_admin) on an EMPTY test database created with
--   TIVIO_TESTDB_NAME=tivio-demodb TIVIO_TESTDB_PORT=55433 services/tivio/scripts/test-db.sh up
-- Everything here is made up: example.com accounts, example.com sources.
--
-- The bytea values are AES-256-GCM sealed credentials (12-byte nonce,
-- ciphertext, tag) as src/crypto.rs writes them, bound to their rows by AAD
-- ('source:{id}' for the Jellyfin admin key, 'access:{id}' for accesses)
-- and encrypted with the demo key
--   TIVIO_SECRET_KEY=00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff
-- Their plaintexts are demo values only (e.g. {"token":"demo-plex-token-ben"}).

BEGIN;

-- Accounts: Anna (the operator's own account), Ben (a friend with his own
-- Plex), and two accounts Root grants accesses to. None of them sees the
-- others.
INSERT INTO auth.users (id, email, aud, role, email_confirmed_at, created_at) VALUES
    ('00000000-0000-4000-a000-00000000a001', 'anna@example.com', 'authenticated', 'authenticated', now(), now() - interval '120 days'),
    ('00000000-0000-4000-a000-00000000a002', 'grosseltern@example.com', 'authenticated', 'authenticated', now(), now() - interval '64 days'),
    ('00000000-0000-4000-a000-00000000a003', 'nachbarn@example.com', 'authenticated', 'authenticated', now(), now() - interval '9 days'),
    ('00000000-0000-4000-a000-00000000a004', 'ben@example.com', 'authenticated', 'authenticated', now(), now() - interval '30 days');

INSERT INTO tivio.accounts_meta (user_id, display_name, created_by) VALUES
    ('00000000-0000-4000-a000-00000000a001', 'Anna', NULL),
    ('00000000-0000-4000-a000-00000000a002', 'Großeltern', '00000000-0000-4000-a000-00000000a001'),
    ('00000000-0000-4000-a000-00000000a003', 'Nachbarn', '00000000-0000-4000-a000-00000000a001'),
    ('00000000-0000-4000-a000-00000000a004', 'Ben', '00000000-0000-4000-a000-00000000a001');

-- No account has administration rights (migration 19); the administration
-- pages belong to the Root account: user name root, password
-- demo-root-password (Argon2id, as src/session/root.rs hashes it).
INSERT INTO tivio_private.root_account (username, password_hash) VALUES
    ('root', '$argon2id$v=19$m=19456,t=2,p=1$lJcVAJrGlfcH0yl/5nOMZw$CeAicdyuXY/XyyY+5xxyuAVGdHF8nwVCR5t1v5cD0mc');

-- Profiles: Anna, Ben and Kinder in Anna's account; Opa and Oma at the
-- grandparents; one each for the neighbours and for Ben's account.
-- Avatars from the catalog (migration 5), as the apps store them; Oma and
-- the neighbours keep their initials.
INSERT INTO public.profiles (user_id, profile_index, profile_id, name, avatar_color_hex, avatar_id) VALUES
    ('00000000-0000-4000-a000-00000000a001', 1, 1, 'Anna', '#8B7CFF', 'avatar_linear_woman_teal'),
    ('00000000-0000-4000-a000-00000000a001', 2, 2, 'Ben', '#1E88E5', 'avatar_linear_man_navy'),
    ('00000000-0000-4000-a000-00000000a001', 3, 3, 'Kinder', '#F4511E', 'avatar_linear_woman_yellow'),
    ('00000000-0000-4000-a000-00000000a002', 1, 1, 'Opa', '#43A047', 'avatar_linear_man_green'),
    ('00000000-0000-4000-a000-00000000a002', 2, 2, 'Oma', '#8E24AA', NULL),
    ('00000000-0000-4000-a000-00000000a003', 1, 1, 'Nachbarn', '#00897B', NULL),
    ('00000000-0000-4000-a000-00000000a004', 1, 1, 'Ben', '#FB8C00', 'avatar_linear_man_navy');

-- Sources:
-- - Root's Jellyfin (no owning account), accepted as every source of Root.
--   Its internal address lets the source page list the Jellyfin users
--   (mock-gateway.js answers there).
-- - Ben's Plex, submitted to Root with a pool of three accesses.
-- - Anna's IPTV (Xtream), accepted; the logins live in the accesses only.
INSERT INTO tivio.sources (id, owner_user_id, type, name, internal_url, public_url, secret_enc, status, created_at) VALUES
    ('00000000-0000-4000-b000-00000000b001', NULL, 'jellyfin', 'Jellyfin',
     'http://localhost:8096', 'https://jellyfin.example.com',
     '\x022ba06e2703bda4156fa79b06c8f8adf545657dfed30ac110a7387426e2b8912b37caa5b1cdc9772edb05a6967d9da5b874e293f977bff494340d5de2bc8cbdd9f209',
     'accepted', now() - interval '100 days'),
    ('00000000-0000-4000-b000-00000000b002', '00000000-0000-4000-a000-00000000a004', 'plex', 'Plex',
     NULL, 'https://plex.example.com', NULL, 'submitted', now() - interval '14 days'),
    ('00000000-0000-4000-b000-00000000b003', '00000000-0000-4000-a000-00000000a001', 'xtream', 'IPTV',
     NULL, 'https://iptv.example.com', NULL, 'accepted', now() - interval '80 days');

-- Accesses and their grants (granted_to: at most one account each).
INSERT INTO tivio.source_accesses (id, source_id, label, credential_enc, granted_to, granted_at, created_at) VALUES
    ('00000000-0000-4000-e000-00000000e001', '00000000-0000-4000-b000-00000000b001', 'Anna',
     '\x56c5d735eb5296859e53c647af814e677477db645aa16b685c406444c3320e69c807567e21e0f4956e13ee5873f3b64eadb62c487c23064f241cf4fd5365c308351335dedf4aa8006a96e09201b08f72e979b281b3ce56a637',
     '00000000-0000-4000-a000-00000000a001', now() - interval '99 days', now() - interval '100 days'),
    ('00000000-0000-4000-e000-00000000e002', '00000000-0000-4000-b000-00000000b001', 'Kinder',
     '\x71b19639ce85e7d6d40f0aa398b1e1845534077a127a26e5267907ba8162dff97d47e653dd9217e47f4066af6af6bbf981c0e6dd600fc1dbd3bebccdc97ff53f4df7a3081b2d97218d2bc7e09e07081adb1cee7dfa8e81e2b8cd900303',
     '00000000-0000-4000-a000-00000000a001', now() - interval '99 days', now() - interval '100 days'),
    ('00000000-0000-4000-e000-00000000e003', '00000000-0000-4000-b000-00000000b001', 'Großeltern',
     '\x5dae2b59d351e3e215f8762f69b04ca9285516974b47f78900f63ba70a55842f3d2bbc70828b9f0b05717d072ae48c937a66a40c545b05d8bf13d4649f1736c9aee2fdac7d182a3382858806154cdc8cf753048b27fdd5f9fce60c009a6c7512557eb9e7f8c223',
     '00000000-0000-4000-a000-00000000a002', now() - interval '60 days', now() - interval '61 days'),
    ('00000000-0000-4000-e000-00000000e004', '00000000-0000-4000-b000-00000000b001', 'gast1',
     '\xfd26e0159a82f974f499d408eef7dbf08354baae630d91edf2d93e702fef057bf459ad3d51837a2a049caa2bee53c4d5559872e6c2172ebea3c36a0c2fa43d4971b2ab9cebc74c716d19052673acc5eccf0b513c1818a9c7',
     NULL, NULL, now() - interval '21 days'),
    ('00000000-0000-4000-e000-00000000e011', '00000000-0000-4000-b000-00000000b002', 'Ben',
     '\x98bffd2a47ffff601889b4be72e10a4c53f34b5a2af6a6e01a44b7f286cedf88c7522c753b96576381f17c4e56c54438b337589bf33291801f0eb1',
     '00000000-0000-4000-a000-00000000a004', now() - interval '12 days', now() - interval '13 days'),
    ('00000000-0000-4000-e000-00000000e012', '00000000-0000-4000-b000-00000000b002', 'gast1',
     '\x82e76b3b3cfd03e4f1b37b5dab3a45e2efbefa8f51445110588b9a49107929dc42f59bff5ba0f1d86d2fd3ba4be4debd88af26aa2a81a748798215d80b',
     NULL, NULL, now() - interval '13 days'),
    ('00000000-0000-4000-e000-00000000e013', '00000000-0000-4000-b000-00000000b002', 'gast2',
     '\xa524385ff2e5f0f297e72f9d5dd591473840a02b4c783bbeaff014d4d8a7a5d887201797ad694cbb53a339d78545763e3efa1d5e8c424dc20eb988bedf',
     NULL, NULL, now() - interval '13 days'),
    ('00000000-0000-4000-e000-00000000e021', '00000000-0000-4000-b000-00000000b003', 'Wohnzimmer',
     '\x6b06ace92c73a85d1d1d4eb4b4d9ec67b6d27f04076ad3aa326f0e3aba13e50a99c191bd98088729f09982339355333b8a21320fd387e2c7318d94866e4d64e380188ee2d8a95dfdb2302ed4270d96e63998a73d04ed41',
     '00000000-0000-4000-a000-00000000a001', now() - interval '79 days', now() - interval '80 days'),
    ('00000000-0000-4000-e000-00000000e022', '00000000-0000-4000-b000-00000000b003', 'Nachbarn',
     '\x07b443faef8e42f384feb5b54985f1249b7d8ed76c49b345d9534091cad13e6d051d031d47e277c6f19c58be460f0820ed6987c8b13811cb31d464ee971d74e9afe91c785331b517c08724ea7be57d9d932a564b4e',
     '00000000-0000-4000-a000-00000000a003', now() - interval '8 days', now() - interval '9 days'),
    ('00000000-0000-4000-e000-00000000e023', '00000000-0000-4000-b000-00000000b003', 'Großeltern',
     '\x2bcc7d4709bf12561725bff8c979a80d1fee876bcdea699d5feb366ae1482937a0ade05c667809f4d70292452f470b89608157980eb7d28b6cb323d20063c8e50858b4d3ad7772cd127f51ee71c282a28c330f2523e07ae1',
     '00000000-0000-4000-a000-00000000a002', now() - interval '2 days', now() - interval '3 days');

-- Profile assignments, each with an access granted to the profile's account.
-- The grandparents' IPTV access is granted but not yet ticked for a profile:
-- nothing is preselected.
INSERT INTO tivio.profile_sources (source_id, user_id, profile_index, sort_order, access_id) VALUES
    ('00000000-0000-4000-b000-00000000b001', '00000000-0000-4000-a000-00000000a001', 1, 0, '00000000-0000-4000-e000-00000000e001'),
    ('00000000-0000-4000-b000-00000000b001', '00000000-0000-4000-a000-00000000a001', 2, 0, '00000000-0000-4000-e000-00000000e001'),
    ('00000000-0000-4000-b000-00000000b001', '00000000-0000-4000-a000-00000000a001', 3, 0, '00000000-0000-4000-e000-00000000e002'),
    ('00000000-0000-4000-b000-00000000b003', '00000000-0000-4000-a000-00000000a001', 1, 1, '00000000-0000-4000-e000-00000000e021'),
    ('00000000-0000-4000-b000-00000000b003', '00000000-0000-4000-a000-00000000a001', 2, 1, '00000000-0000-4000-e000-00000000e021'),
    ('00000000-0000-4000-b000-00000000b001', '00000000-0000-4000-a000-00000000a002', 1, 0, '00000000-0000-4000-e000-00000000e003'),
    ('00000000-0000-4000-b000-00000000b001', '00000000-0000-4000-a000-00000000a002', 2, 0, '00000000-0000-4000-e000-00000000e003'),
    ('00000000-0000-4000-b000-00000000b003', '00000000-0000-4000-a000-00000000a003', 1, 0, '00000000-0000-4000-e000-00000000e022'),
    ('00000000-0000-4000-b000-00000000b002', '00000000-0000-4000-a000-00000000a004', 1, 0, '00000000-0000-4000-e000-00000000e011');

COMMIT;
