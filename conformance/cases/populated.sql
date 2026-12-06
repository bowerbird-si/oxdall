-- Synthetic input for a stopped Heimdall 2.8.5 snapshot, never production data.
INSERT INTO users (id, username, email, password, public_front) VALUES
 (2, 'editor', 'fixture@example.test', NULL, 0),
 (3, 'viewer', 'fixture@example.test', NULL, 1);

INSERT INTO items (id, title, url, description, user_id, type, appid, class, deleted_at) VALUES
 (10, 'Shared tile', 'https://shared.example.test', '{malformed  :  [ ', 0, 0, 'local', NULL, NULL),
 (11, 'Deleted tile', 'https://deleted.example.test', NULL, 2, 0, NULL, NULL, '2026-01-02 03:04:05'),
 (12, 'Private torrents', 'https://qbit.example.test', NULL, 2, 0, '3ebd4dd8afe6308e392ccf09e3516eee99a1e8df', 'qBittorrent', NULL),
 (13, 'Other profiles tile', 'https://qbit.example.test', NULL, 3, 0, '3ebd4dd8afe6308e392ccf09e3516eee99a1e8df', 'qBittorrent', NULL),
 (14, 'Unported', 'https://unported.example.test', NULL, 0, 0, 'local', 'PrivateApp', NULL),
 (15, 'Folder', '', NULL, 2, 1, NULL, NULL, NULL);

INSERT INTO item_tag (item_id, tag_id, created_at, updated_at) VALUES
 (10, 0, '2026-01-01 01:02:03', '2026-01-04 01:02:03'),
 (10, 0, '2026-01-02 01:02:03', '2026-01-05 01:02:03');

UPDATE settings SET value = 'base for absent rows' WHERE id = 10;
INSERT INTO setting_user (setting_id, user_id, uservalue) VALUES (10, 2, '');
INSERT INTO applications (appid, name, sha, description, class)
 VALUES ('local', 'A private installation', 'local-revision', 'Do not replace', 'PrivateApp');

INSERT INTO jobs (queue, payload, attempts, reserved_at, available_at, created_at)
 VALUES ('default', 'opaque PHP queue payload', 2, NULL, 1767225600, 1767225540);
INSERT INTO failed_jobs (connection, queue, payload, exception)
 VALUES ('database', 'default', 'opaque PHP failed payload', 'fixture exception');
INSERT INTO password_reset_tokens (email, token) VALUES ('fixture@example.test', 'expired-fixture-token');
INSERT INTO cache (`key`, value, expiration) VALUES ('sample', 'opaque', 1767225600);
INSERT INTO cache_locks (`key`, owner, expiration) VALUES ('sample', 'original-owner', 1767225600);
UPDATE migrations SET batch = 7 WHERE id = 20;
