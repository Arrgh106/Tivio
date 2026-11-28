-- Demo data for the README and docs screenshots (scripts/screenshots/README.md).
-- Run as superuser (supabase_admin) on an EMPTY test database created with
--   TIVIO_TESTDB_NAME=tivio-demodb TIVIO_TESTDB_PORT=55433 services/tivio/scripts/test-db.sh up
-- Everything here is made up: example.com accounts, example.com sources.
--
-- The bytea values are AES-256-GCM sealed credentials (12-byte nonce,
-- ciphertext, tag) as src/crypto.rs writes them, bound to their rows by AAD
-- and encrypted with the demo key
--   TIVIO_SECRET_KEY=00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff
-- Their plaintexts are demo values only (e.g. {"token":"demo-plex-token-anna"}).

BEGIN;

-- Accounts: Anna (instance admin) and two household accounts she shares with.
INSERT INTO auth.users (id, email, aud, role, email_confirmed_at, created_at) VALUES
    ('00000000-0000-4000-a000-00000000a001', 'anna@example.com', 'authenticated', 'authenticated', now(), now() - interval '120 days'),
    ('00000000-0000-4000-a000-00000000a002', 'grosseltern@example.com', 'authenticated', 'authenticated', now(), now() - interval '64 days'),
    ('00000000-0000-4000-a000-00000000a003', 'nachbarn@example.com', 'authenticated', 'authenticated', now(), now() - interval '9 days');

INSERT INTO tivio.accounts_meta (user_id, display_name, created_by) VALUES
    ('00000000-0000-4000-a000-00000000a001', 'Anna', NULL),
    ('00000000-0000-4000-a000-00000000a002', 'Großeltern', '00000000-0000-4000-a000-00000000a001'),
    ('00000000-0000-4000-a000-00000000a003', 'Nachbarn', '00000000-0000-4000-a000-00000000a001');

INSERT INTO tivio.instance_admins (user_id) VALUES ('00000000-0000-4000-a000-00000000a001');

-- Profiles: Anna, Ben and Kinder in Anna's account; one each for the others.
INSERT INTO public.profiles (user_id, profile_index, profile_id, name, avatar_color_hex) VALUES
    ('00000000-0000-4000-a000-00000000a001', 1, 1, 'Anna', '#8B7CFF'),
    ('00000000-0000-4000-a000-00000000a001', 2, 2, 'Ben', '#1E88E5'),
    ('00000000-0000-4000-a000-00000000a001', 3, 3, 'Kinder', '#F4511E'),
    ('00000000-0000-4000-a000-00000000a002', 1, 1, 'Großeltern', '#43A047'),
    ('00000000-0000-4000-a000-00000000a003', 1, 1, 'Nachbarn', '#00897B');

-- Anna's sources. The Jellyfin one has an internal address so the edit page
-- can list its users (mock-kong.js answers there as a Jellyfin server).
INSERT INTO tivio.sources (id, owner_user_id, type, name, internal_url, public_url, secret_enc, created_at) VALUES
    ('00000000-0000-4000-b000-00000000b001', '00000000-0000-4000-a000-00000000a001', 'jellyfin', 'Jellyfin',
     'http://localhost:8096', 'https://jellyfin.example.com', '\xc8d868b59f5879eec20f2b6fd4c3264986bc85adaa2a179d49a992b2bb6f9739043c816cecb020fabff04698906e84a77618a0201158ee161258c308a21faa4f38a799', now() - interval '100 days'),
    ('00000000-0000-4000-b000-00000000b002', '00000000-0000-4000-a000-00000000a001', 'plex', 'Plex',
     NULL, 'https://plex.example.com', NULL, now() - interval '90 days'),
    ('00000000-0000-4000-b000-00000000b003', '00000000-0000-4000-a000-00000000a001', 'xtream', 'IPTV',
     NULL, 'https://iptv.example.com', '\x706486eb1731acb6b06e8aef6ccdfd30250a7c9b85c54d4204fb048988c00193720ed79c98442b1a17bba9ee6d718c98ac415c5beccf07a6a7f452a597b91fbddc', now() - interval '80 days');

INSERT INTO tivio.profile_sources (source_id, user_id, profile_index, sort_order, credential_enc) VALUES
    ('00000000-0000-4000-b000-00000000b001', '00000000-0000-4000-a000-00000000a001', 1, 0, '\xbbd95848d882ef1cced4517dfa864b8b1c7d11bceef243c12512408a2c588566a2e98e1557134594ed9078651a29f7e732baffbc9d38232f47f88afa5edb706018c156d2fb2b9647fa5a2f9c652baac0'),
    ('00000000-0000-4000-b000-00000000b001', '00000000-0000-4000-a000-00000000a001', 2, 0, '\x18aac23bfd3bf7ecf15a42fbc773ebc03e25048ddf97d6cb5e5bc68cd236d4a599444bb051b455a3a7197ea443ca60c178356f4c35b989f225a93593088f55bba8d7ec5ee0b84e5bd6be00619f70'),
    ('00000000-0000-4000-b000-00000000b001', '00000000-0000-4000-a000-00000000a001', 3, 0, '\xf14ea34c7eb0cb1e898b51338a97738c64a30e35e75540eaa1c2ec821abde2e08670050cad5ac6d5dcd3f05e1cd6057443b7def96dd595c14a07f51c9e1a0e31048e34ed7da11b9b56becdfe2c797476600721af'),
    ('00000000-0000-4000-b000-00000000b002', '00000000-0000-4000-a000-00000000a001', 1, 1, '\x56d0d5599e3c7c9e702b780b85ad2e5be4d6449ce21fb71f6ea35e934677802c9a10376e111a98af4dd57bc19de556a9d6da77a276c467e0dd66f321'),
    ('00000000-0000-4000-b000-00000000b002', '00000000-0000-4000-a000-00000000a001', 2, 1, '\x816546d8d358912afa8149be52379f0cd4c5f06445cb00d8163b9cdc83672e0c0d2b60df2c949b88feaa12d18e1a702337477a389129af4a677486'),
    ('00000000-0000-4000-b000-00000000b003', '00000000-0000-4000-a000-00000000a001', 1, 2, NULL),
    ('00000000-0000-4000-b000-00000000b003', '00000000-0000-4000-a000-00000000a001', 2, 2, NULL);

-- One offer: Anna's Jellyfin to the grandparents, accepted and assigned.
INSERT INTO tivio.source_offers (source_id, to_user_id, state, credential_enc, offered_at, decided_at) VALUES
    ('00000000-0000-4000-b000-00000000b001', '00000000-0000-4000-a000-00000000a002', 'accepted',
     '\xeb64fdf24fc2f92a1dc0323387cf58e055f05c646dc7f50c71cb1b2ada90b3f7724f75867144f205186e381bd674a915a8842b866323534f02083a7e84bad74d2dd31d7f672a72ee6ee56d29cc1e7dbe44609bba3f1d09749130f517d42e', now() - interval '60 days', now() - interval '59 days');

INSERT INTO tivio.profile_sources (source_id, user_id, profile_index, sort_order, credential_enc) VALUES
    ('00000000-0000-4000-b000-00000000b001', '00000000-0000-4000-a000-00000000a002', 1, 0, NULL);

COMMIT;
