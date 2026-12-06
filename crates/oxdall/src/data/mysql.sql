-- Schema and bootstrap data for Heimdall v2.8.5 (see NOTICE).
CREATE TABLE `migrations` (
    `id` int unsigned not null auto_increment primary key,
    `migration` varchar(255) not null,
    `batch` int not null
) ENGINE=InnoDB DEFAULT CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci;
CREATE TABLE `items` (
    `id` int unsigned not null auto_increment primary key,
    `title` varchar(255) not null,
    `colour` varchar(255),
    `icon` varchar(255),
    `url` varchar(255) not null,
    `description` text,
    `pinned` tinyint(1) not null default '0',
    `order` int not null default '0',
    `deleted_at` timestamp null,
    `created_at` timestamp null,
    `updated_at` timestamp null,
    `type` int not null default '0',
    `user_id` int not null default '1',
    `class` varchar(255),
    `appid` varchar(255),
    `appdescription` text,
    `role` text,
    INDEX `items_type_index` (`type`),
    INDEX `items_user_id_index` (`user_id`)
) ENGINE=InnoDB DEFAULT CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci;
CREATE TABLE `settings` (
    `id` int unsigned not null auto_increment primary key,
    `group_id` int not null default '0',
    `key` varchar(255) not null,
    `type` varchar(255) not null default 'text',
    `options` text,
    `label` varchar(255) not null,
    `value` varchar(255),
    `order` varchar(255) not null default '0',
    `system` tinyint(1) not null default '0'
) ENGINE=InnoDB DEFAULT CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci;
CREATE TABLE `setting_groups` (
    `id` int unsigned not null auto_increment primary key,
    `title` varchar(255) not null,
    `order` int not null default '0'
) ENGINE=InnoDB DEFAULT CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci;
CREATE TABLE `item_tag` (
    `item_id` int unsigned not null,
    `tag_id` int unsigned not null,
    `created_at` timestamp null,
    `updated_at` timestamp null,
    constraint `item_tag_item_id_foreign` foreign key(`item_id`) references `items`(`id`) ON DELETE CASCADE,
    constraint `item_tag_tag_id_foreign` foreign key(`tag_id`) references `items`(`id`) ON DELETE CASCADE,
    INDEX `item_tag_item_id_index` (`item_id`),
    INDEX `item_tag_tag_id_index` (`tag_id`)
) ENGINE=InnoDB DEFAULT CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci;
CREATE TABLE `users` (
    `id` int unsigned not null auto_increment primary key,
    `username` varchar(255) not null,
    `email` varchar(255) not null,
    `avatar` varchar(255),
    `password` varchar(255),
    `autologin` varchar(255),
    `public_front` tinyint(1) not null default '0',
    `remember_token` varchar(100),
    `created_at` timestamp null,
    `updated_at` timestamp null,
    UNIQUE INDEX `users_username_unique` (`username`),
    INDEX `users_autologin_index` (`autologin`)
) ENGINE=InnoDB DEFAULT CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci;
CREATE TABLE `password_reset_tokens` (
    `email` varchar(255) not null,
    `token` varchar(255) not null,
    `created_at` timestamp null,
    INDEX `password_resets_email_index` (`email`)
) ENGINE=InnoDB DEFAULT CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci;
CREATE TABLE `setting_user` (
    `setting_id` int unsigned not null,
    `user_id` int unsigned not null,
    `uservalue` varchar(255),
    constraint `setting_user_setting_id_foreign` foreign key(`setting_id`) references `settings`(`id`) ON DELETE CASCADE,
    constraint `setting_user_user_id_foreign` foreign key(`user_id`) references `users`(`id`) ON DELETE CASCADE,
    primary key (`setting_id`, `user_id`),
    INDEX `setting_user_setting_id_index` (`setting_id`),
    INDEX `setting_user_user_id_index` (`user_id`)
) ENGINE=InnoDB DEFAULT CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci;
CREATE TABLE `applications` (
    `appid` varchar(255) not null,
    `name` varchar(255) not null,
    `sha` varchar(255),
    `icon` varchar(255),
    `website` varchar(255),
    `license` varchar(255),
    `description` mediumtext,
    `enhanced` tinyint(1) not null default '0',
    `tile_background` varchar(255) not null default 'dark',
    `created_at` timestamp null,
    `updated_at` timestamp null,
    `class` varchar(255),
    UNIQUE INDEX `applications_appid_unique` (`appid`),
    UNIQUE INDEX `applications_name_unique` (`name`),
    UNIQUE INDEX `applications_sha_unique` (`sha`),
    INDEX `applications_class_index` (`class`)
) ENGINE=InnoDB DEFAULT CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci;
CREATE TABLE `jobs` (
    `id` bigint unsigned not null auto_increment primary key,
    `queue` varchar(255) not null,
    `payload` longtext not null,
    `attempts` tinyint unsigned not null,
    `reserved_at` int unsigned,
    `available_at` int unsigned not null,
    `created_at` int unsigned not null,
    INDEX `jobs_queue_index` (`queue`)
) ENGINE=InnoDB DEFAULT CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci;
CREATE TABLE `failed_jobs` (
    `id` bigint unsigned not null auto_increment primary key,
    `connection` text not null,
    `queue` text not null,
    `payload` longtext not null,
    `exception` longtext not null,
    `failed_at` timestamp not null default CURRENT_TIMESTAMP
) ENGINE=InnoDB DEFAULT CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci;
CREATE TABLE `cache` (
    `key` varchar(255) not null,
    `value` mediumtext not null,
    `expiration` int not null,
    primary key (`key`)
) ENGINE=InnoDB DEFAULT CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci;
CREATE TABLE `cache_locks` (
    `key` varchar(255) not null,
    `owner` varchar(255) not null,
    `expiration` int not null,
    primary key (`key`)
) ENGINE=InnoDB DEFAULT CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci;
