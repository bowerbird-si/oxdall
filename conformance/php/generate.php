<?php

// Verify and record facts from the pinned PHP-created SQLite database.
// Only the synthetic migration/seed database is valid input.
declare(strict_types=1);

$dir = dirname(__DIR__);
$rust = dirname($dir) . '/crates/oxdall/src/data';
$case = static function (string $group) use ($dir): array {
    $cases = json_decode(file_get_contents("$dir/cases/$group.json"), true, flags: JSON_THROW_ON_ERROR)['cases'];
    $ids = array_column($cases, 'id');
    if ($ids === [] || count(array_unique($ids)) !== count($cases)) {
        throw new RuntimeException("Invalid M0 case IDs in $group");
    }
    return $cases;
};
$check = static function (bool $ok, string $reason): void {
    if (!$ok) {
        throw new RuntimeException($reason);
    }
};
$oracle = new PDO('sqlite:' . $argv[1]);
$oxdall = new PDO('sqlite::memory:');
$oxdall->exec(file_get_contents("$rust/sqlite.sql"));
$oxdall->exec(file_get_contents("$rust/seed.sql"));
$schema = static function (PDO $db): array {
    return $db->query("SELECT type, name, tbl_name, sql FROM sqlite_master WHERE name NOT LIKE 'sqlite_%' ORDER BY name")
        ->fetchAll(PDO::FETCH_ASSOC);
};
$normalize = static function (array $schema): array {
    foreach ($schema as &$entry) {
        $entry['sql'] = preg_replace(['/\s+/', '/\( /', '/ \)/'], [' ', '(', ')'], $entry['sql']);
    }
    return $schema;
};
$check($normalize($schema($oracle)) === $normalize($schema($oxdall)), 'Rust and PHP SQLite schemas differ');

[$fresh, $populated] = $case('database');
$count = static fn (PDO $db, string $query): int => (int) $db->query($query)->fetchColumn();
$check($count($oracle, "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'") === $fresh['tables'], 'table count changed');
$check($count($oracle, 'SELECT COUNT(*) FROM settings') === $fresh['settings'], 'settings count changed');
$check($count($oracle, 'SELECT COUNT(*) FROM migrations') === $fresh['migration_count'], 'ledger length changed');

$seedQueries = [
    'migrations' => 'SELECT * FROM migrations ORDER BY id',
    'setting_groups' => 'SELECT * FROM setting_groups ORDER BY id',
    'settings' => 'SELECT id, group_id, key, type, CASE WHEN id = 5 THEN NULL ELSE options END AS options, label, value, "order", system FROM settings ORDER BY id',
    'users' => 'SELECT id, username, email, password, public_front FROM users ORDER BY id',
    'items' => 'SELECT id, title, url, type, user_id, pinned, "order" FROM items ORDER BY id',
];
$seed = [];
foreach ($seedQueries as $name => $query) {
    $seed[$name] = $oracle->query($query)->fetchAll(PDO::FETCH_ASSOC);
    $check($seed[$name] === $oxdall->query($query)->fetchAll(PDO::FETCH_ASSOC), "Seed data differ: $query");
}
// ICU may update language display names independently of Heimdall. Compare
// locale keys, not translations composed by the system's ICU version.
$languages = static fn (PDO $db): array => array_keys(json_decode(
    $db->query('SELECT options FROM settings WHERE id = 5')->fetchColumn(), true, flags: JSON_THROW_ON_ERROR,
));
$check($languages($oracle) === $languages($oxdall), 'Seeded language choices differ');

$seed['language_keys'] = $languages($oracle);
$objects = $normalize($schema($oracle));
$columns = [];
foreach ($objects as $object) {
    if ($object['type'] === 'table') {
        $columns[$object['name']] = $oracle->query('PRAGMA table_info(' . $oracle->quote($object['name']) . ')')
            ->fetchAll(PDO::FETCH_ASSOC);
    }
}
$snapshots = [
    'sqlite-schema' => ['objects' => $objects, 'columns' => $columns],
    'sqlite-seed' => $seed,
];

$oracle->exec(file_get_contents("$dir/cases/{$populated['populate']}"));
$stmt = $oracle->prepare('UPDATE users SET password = ? WHERE id = 2');
$stmt->execute([password_hash('fixture-editor-password', PASSWORD_BCRYPT, ['cost' => 4])]);
$check($count($oracle, 'SELECT COUNT(*) FROM items WHERE type = 0 AND deleted_at IS NULL') === $populated['live_tiles'], 'live tile count changed');
$check($count($oracle, 'SELECT COUNT(*) FROM users') === $populated['users'], 'populated user count changed');

$case('nginx');
$case('qbittorrent');
$fixtureDir = "$dir/fixtures";
if (!is_dir($fixtureDir) && !mkdir($fixtureDir, 0755, true)) {
    throw new RuntimeException('Could not create fixture directory');
}
foreach ($snapshots as $id => $output) {
    $fixture = [
        'id' => $id,
        'provenance' => [
            'upstream' => 'linuxserver/Heimdall v2.8.5',
            'commit' => '1d1f324bf552420e8aa05ea57762b10ffadd241b',
            'php' => PHP_MAJOR_VERSION . '.' . PHP_MINOR_VERSION,
            'generator' => 'conformance/generate.sh',
        ],
        'output' => $output,
    ];
    $json = json_encode($fixture, JSON_PRETTY_PRINT | JSON_UNESCAPED_SLASHES | JSON_UNESCAPED_UNICODE | JSON_THROW_ON_ERROR);
    $check(file_put_contents("$fixtureDir/$id.json", $json . "\n") !== false, "Could not write $id");
}
fwrite(STDOUT, "Pinned PHP SQLite schema and seed match the Rust schema and seed. Generated two JSON fixtures.\n");
