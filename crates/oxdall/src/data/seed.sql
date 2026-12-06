-- Schema and bootstrap data for Heimdall v2.8.5 (see NOTICE).
INSERT INTO migrations VALUES
  (1, '2018_01_27_155922_create_items_table', 1),
  (2, '2018_02_04_185524_create_settings_table', 1),
  (3, '2018_02_04_185802_create_setting_groups_table', 1),
  (4, '2018_02_16_175830_add_columns_to_items_for_groups', 1),
  (5, '2018_02_16_193703_item_tag', 1),
  (6, '2018_10_12_122907_create_users_table', 1),
  (7, '2018_10_12_123036_create_password_resets_table', 1),
  (8, '2018_10_12_131222_add_user_id_to_items_table', 1),
  (9, '2018_10_12_140451_create_setting_user_pivot_table', 1),
  (10, '2018_10_18_110905_create_applications_table', 1),
  (11, '2018_10_23_132008_add_class_to_items_table', 1),
  (12, '2018_10_31_191604_create_jobs_table', 1),
  (13, '2018_11_06_112434_create_failed_jobs_table', 1),
  (14, '2022_03_15_140911_add_appid_to_items', 1),
  (15, '2022_03_16_093044_add_class_to_application', 1),
  (16, '2022_03_16_181343_add_app_description_to_items', 1),
  (17, '2023_01_27_121000_add_role_to_item', 1),
  (18, '2024_02_16_000000_rename_password_resets_table', 1),
  (19, '2025_07_17_134226_create_cache_table', 1),
  (20, '2026_07_09_120000_reassign_orphaned_items', 1);
INSERT INTO setting_groups VALUES
  (1, 'app.settings.system', 0),
  (2, 'app.settings.appearance', 1),
  (3, 'app.settings.miscellaneous', 2),
  (4, 'app.settings.advanced', 3);
INSERT INTO settings VALUES
  (1, 1, 'version', 'text', NULL, 'app.settings.version', '2.8.5', '0', 1),
  (2, 2, 'background_image', 'image', NULL, 'app.settings.background_image', NULL, '0', 0),
  (3, 3, 'homepage_search', 'boolean', NULL, 'app.settings.homepage_search', NULL, '0', 0),
  (4, 3, 'search_provider', 'select', '{"none":"app.options.none","google":"app.options.google","ddg":"app.options.ddg","qwant":"app.options.qwant","bing":"app.options.bing","startpage":"app.options.startpage"}', 'app.settings.search_provider', NULL, '0', 0),
  (5, 1, 'language', 'select', '{"az":"Az\u0259rbaycan (Azerbaijani)","br":"Brezhoneg (Breton)","cs":"\u010ce\u0161tina (Czech)","da":"Dansk (Danish)","de":"Deutsch (German)","el":"\u0395\u03bb\u03bb\u03b7\u03bd\u03b9\u03ba\u03ac (Greek)","en":"English (English)","es":"Espa\u00f1ol (Spanish)","fi":"Suomi (Finnish)","fr":"Fran\u00e7ais (French)","hu":"Magyar (Hungarian)","it":"Italiano (Italian)","jp":"Jp (Jp)","ko":"\ud55c\uad6d\uc5b4 (Korean)","lmo":"Lombard (Lombard)","nl":"Nederlands (Dutch)","no":"Norsk (Norwegian)","pl":"Polski (Polish)","pt":"Portugu\u00eas (Portuguese)","rs":"Rs (Rs)","ru":"\u0420\u0443\u0441\u0441\u043a\u0438\u0439 (Russian)","sl":"Sloven\u0161\u010dina (Slovenian)","sv":"Svenska (Swedish)","tr":"T\u00fcrk\u00e7e (Turkish)","uk":"\u0423\u043a\u0440\u0430\u0457\u043d\u0441\u044c\u043a\u0430 (Ukrainian)","zh":"\u4e2d\u6587 (Chinese)","zh_TW":"\u4e2d\u6587 (Chinese)"}', 'app.settings.language', 'en', '0', 0),
  (7, 3, 'window_target', 'select', '{"current":"app.settings.window_target.current","heimdall":"app.settings.window_target.one","_blank":"app.settings.window_target.new"}', 'app.settings.window_target', 'heimdall', '0', 0),
  (8, 1, 'support', 'text', NULL, 'app.settings.support', '<a rel="noopener" target="_blank" href="https://discord.gg/CCjHKn4">Discord</a> | <a rel="noopener" target="_blank" href="https://github.com/linuxserver/Heimdall">Github</a> | <a rel="noopener" target="_blank" href="https://blog.heimdall.site/">Blog</a>', '0', 1),
  (9, 1, 'donate', 'text', NULL, 'app.settings.donate', '<a rel="noopener" target="_blank" href="https://www.paypal.me/heimdall">Paypal</a>', '0', 1),
  (10, 4, 'custom_css', 'textarea', NULL, 'app.settings.custom_css', '', '0', 0),
  (11, 4, 'custom_js', 'textarea', NULL, 'app.settings.custom_js', '', '0', 0),
  (12, 2, 'trianglify', 'boolean', NULL, 'app.settings.trianglify', NULL, '0', 0),
  (13, 2, 'trianglify_seed', 'text', NULL, 'app.settings.trianglify_seed', 'heimdall', '0', 0),
  (14, 2, 'treat_tags_as', 'select', '{"folders":"app.settings.folders","tags":"app.settings.tags","categories":"app.settings.categories"}', 'app.settings.treat_tags_as', 'folders', '0', 0),
  (15, 4, 'default_tag', 'select', NULL, 'app.settings.default_tag', '', '0', 0),
  (16, 4, 'skip_tls_verification', 'boolean', NULL, 'app.settings.skip_tls_verification', '0', '0', 0);
INSERT INTO items (id, title, url, type, user_id, pinned, `order`, created_at, updated_at) VALUES (0, 'app.dashboard', '', 1, 0, 0, 0, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP);
INSERT INTO users (id, username, email, password, public_front, created_at, updated_at) VALUES (1, 'admin', 'admin@test.com', NULL, 0, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP);
