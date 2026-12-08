BEGIN;
SET LOCAL lock_timeout = '3s';

LOCK TABLE public.notification_templates IN SHARE ROW EXCLUSIVE MODE;

DO $ledger$
DECLARE
    later text;
BEGIN
    IF pg_catalog.to_regclass('public.schema_migrations') IS NULL THEN
        RETURN;
    END IF;
    SELECT pg_catalog.max(filename) INTO later
    FROM public.schema_migrations
    WHERE filename ~ '^[0-9]{3}_epoch4_' AND filename > '018_epoch4_notification_template_minijinja.sql';
    IF later IS NOT NULL THEN
        RAISE EXCEPTION 'revert % first', later;
    END IF;
    DELETE FROM public.schema_migration_checksums WHERE filename = '018_epoch4_notification_template_minijinja.sql';
    DELETE FROM public.schema_migrations WHERE filename = '018_epoch4_notification_template_minijinja.sql';
END
$ledger$;

DO $revert$
DECLARE
    item record;
    target record;
BEGIN
    FOR item IN
        SELECT source.template_key, source.channel_id, source.format_variant, source.minijinja_sha256
        FROM (VALUES
        ('ALARM_DISPATCH_NOTIFICATION', NULL::character varying, 'plain', 'f1eaa9f6b7e2a7c879cab115ad9e91d01ddad6ccc9fef150dc3e784a36d492a3'),
        ('ALARM_DISPATCH_NOTIFICATION', NULL::character varying, 'richtext', '2a2b14990c33c8b3f1944e9eb9b22a6a1ce583b5e9e48e9b59661208b01ef05e'),
        ('ALARM_DISPATCH_NOTIFICATION_GROUP', NULL::character varying, 'plain', '56cdbf709f6ec8064a01804511ee467d9a30984c1ab2994bee3d22bd256f1014'),
        ('ALARM_DISPATCH_NOTIFICATION_GROUP', NULL::character varying, 'richtext', '0fc0a31115c42d3e742786a97aaa269daf7c318448d04bdc36486f6e82003738'),
        ('CELEBRATION_ANNIVERSARY', NULL::character varying, 'plain', 'e54aa04a1c47d6b1ce6b7810ed89449c0ddc4ac971c0bc3d42183b93dd1a7227'),
        ('CELEBRATION_ANNIVERSARY', NULL::character varying, 'richtext', '4f2602b6a685a01a9592241f2f8295031aa1e5b5e67c458ff5d4662adcdfd591'),
        ('CELEBRATION_BIRTHDAY', NULL::character varying, 'plain', '24e2da516d014f20e257d1526128731cddbf3a1f764342fba082081632deb9a1'),
        ('CELEBRATION_BIRTHDAY', NULL::character varying, 'richtext', 'e94523eaaec185e54029d59028b00b9ace7c6097d14b8791475e30805c043a54'),
        ('CMD_ALARM_ADDED', NULL::character varying, 'plain', '6febef88424e04c7aa24f91643c52d655509a61c64fdaaa3a53ea79659df20ec'),
        ('CMD_ALARM_ADDED', NULL::character varying, 'richtext', 'd672f8e2e326634a7932738ec64257d0f3e34020a4fed01be08edf27d901f7fa'),
        ('CMD_ALARM_CLEARED', NULL::character varying, 'plain', '99fa93cedd167009e5cb280f0dc446b4dc429ae84feed812fc4ff38b09f9ea36'),
        ('CMD_ALARM_CLEARED', NULL::character varying, 'richtext', '99fa93cedd167009e5cb280f0dc446b4dc429ae84feed812fc4ff38b09f9ea36'),
        ('CMD_ALARM_LIST', NULL::character varying, 'plain', '3a72d6a928b36eaf822cc780cc298b8ff955baff8dd12e225ca1e78c173a16b8'),
        ('CMD_ALARM_LIST', NULL::character varying, 'richtext', 'ab7a0c8aa47f5b54398beece876cc301ece0c210350c01c5fc1e024c7d766040'),
        ('CMD_ALARM_REMOVED', NULL::character varying, 'plain', 'd3be45aaab3ca5b0ef4da6a8e216373fbd1a9383cab6cb5f0b7a2668fcbeb50e'),
        ('CMD_ALARM_REMOVED', NULL::character varying, 'richtext', '45a21cff1f712365bea677af939cb5c75991e43f3290d55cfb4d2ca949c4cd89'),
        ('CMD_AMBIGUOUS_MEMBER', NULL::character varying, 'plain', 'c3b511f1fe0e1d0ab5c335a59942ec330c2e492d7d2605b48f9d64320ef0543c'),
        ('CMD_AMBIGUOUS_MEMBER', NULL::character varying, 'richtext', '75655a37b5c2ee4db40acf3bce2567f8bed6520e7e1348ec4d38184b3125d1bf'),
        ('CMD_CALENDAR', NULL::character varying, 'plain', '87bedd1313ebda147ab062cfeb5d44b26dcfcc30864d1f2710b566486af702b0'),
        ('CMD_CALENDAR', NULL::character varying, 'richtext', '719da71631cab7f6a32a6180945e9ea7dfd2b90017082fa6578a79891db68661'),
        ('CMD_CHANNEL_SCHEDULE', NULL::character varying, 'plain', '1f5fb9b6f441453c4e9f4d9fc539a03c0c1a3cfda08d831a8f612a75f9dede25'),
        ('CMD_CHANNEL_SCHEDULE', NULL::character varying, 'richtext', '9310e6e339378f0364de923929522a571fd4c1c03690687ffef65ad9a6d9936a'),
        ('CMD_HELP', NULL::character varying, 'plain', '1c6b1a0bb5c0ebff3d53a1318b39591fb402a9d7c9f7efd116d13db7611affb5'),
        ('CMD_HELP', NULL::character varying, 'richtext', 'e184897e5df8da05633cedbb13780d2714bd2e3f0ab7169a3c8d56f01fc2876b'),
        ('CMD_LIVE_STREAMS', NULL::character varying, 'plain', 'b38a8522494181a75ce20c1cedb77a813f0ae3dfda5938dc4dc3a6e5d9bd3ea5'),
        ('CMD_LIVE_STREAMS', NULL::character varying, 'richtext', 'f6002737fd7b431bd2cb113dbfbfa528571365fd72d0a3fda183f80ce1b1583d'),
        ('CMD_MEMBER_DIRECTORY', NULL::character varying, 'plain', '0243863589fda880f136b02adc21233402fb2287b43d4e712ca7710ef35c8497'),
        ('CMD_MEMBER_DIRECTORY', NULL::character varying, 'richtext', '4a7a900c0a4e3f3e932ac8543427c512acd2c168703c1b6d2f538b28f95d611c'),
        ('CMD_MEMBER_NO_UPCOMING', NULL::character varying, 'plain', '655638b10c7d7b3db873e71f854c08bb264eb661df07c533584649f6f6b31a86'),
        ('CMD_MEMBER_NO_UPCOMING', NULL::character varying, 'richtext', 'fcf8c64d790fd9b578a0d192624e80d4cec6089d8bedb9f598b235ba97a5f95a'),
        ('CMD_MEMBER_NOT_FOUND', NULL::character varying, 'plain', '7842240a313e9e90d954f04ee22c1da9ee9cbc0ad5143dd594d9dbf4bb3dc580'),
        ('CMD_MEMBER_NOT_FOUND', NULL::character varying, 'richtext', '7842240a313e9e90d954f04ee22c1da9ee9cbc0ad5143dd594d9dbf4bb3dc580'),
        ('CMD_MEMBER_NOT_LIVE', NULL::character varying, 'plain', '62b678ca4165e688cc8e7b54c7a1fdeb2086bad044c3a6746c1558ac4ecc6038'),
        ('CMD_MEMBER_NOT_LIVE', NULL::character varying, 'richtext', '8649605db717fcca5952ca57f57e9a56242bea1c3f1dbdfe6e34b1ca34561396'),
        ('CMD_PROFILE', NULL::character varying, 'plain', 'b8e895e557f344107070abbe77921931399f68fe9c3b97da2052e9a7edcb616a'),
        ('CMD_PROFILE', NULL::character varying, 'richtext', '9933d4cf92dc073af2c5e210cd76011b5c415fe191732712a068e200ab3a9f42'),
        ('CMD_UPCOMING_STREAMS', NULL::character varying, 'plain', '52e8e552232bf8200e5291c3d26bccf55cfef39a029061a867b3e0ae84ae69eb'),
        ('CMD_UPCOMING_STREAMS', NULL::character varying, 'richtext', '4a270e27671237b04d55734bf426b472b3f1297494fb9b860c1d48f35190c171'),
        ('OUTBOX_COMMUNITY', NULL::character varying, 'plain', '9b6334b7fa94143c712955ee173b723b039b6b020063a17ca41fa605d6e4004c'),
        ('OUTBOX_COMMUNITY', NULL::character varying, 'richtext', 'c669bcb28275bc4443e05e14bc8b6cc416c8f509d88602c08537719716cf1c26'),
        ('OUTBOX_COMMUNITY_GROUP', NULL::character varying, 'plain', '9f7504b0cd46d1f507e177f48e4988e5a585b09a8f67599acf672fa0d3953f3c'),
        ('OUTBOX_COMMUNITY_GROUP', NULL::character varying, 'richtext', '91cafa02c339eed4014c1fa4e9f09ea1bcbc7cbe021cd06dedc393bc86fa9c44'),
        ('OUTBOX_SHORTS', NULL::character varying, 'plain', 'dff9649c3987539b0487b8b622d743eae3aa7a49a012bdbdc6049f5a73cba90e'),
        ('OUTBOX_SHORTS', NULL::character varying, 'richtext', '7d01356c6fe1e641fe1ee47d4ad3bb3178c9ca4f02df03102c39accaa27f10a6'),
        ('OUTBOX_SHORTS_GROUP', NULL::character varying, 'plain', '197858e12ac34966e0fa016d9c89eeed7feffb8f1a6890c5ea5a535061791835'),
        ('OUTBOX_SHORTS_GROUP', NULL::character varying, 'richtext', '389313652b4d0f5f6dc540446186aee798cc8cf58f81e3f87e80f5bc577175f6'),
        ('OUTBOX_VIDEO', NULL::character varying, 'plain', '862d4fd144ca588fbaa0cc5885f8fae874ea11a3a781230bcea3d875d5fd7bff'),
        ('OUTBOX_VIDEO', NULL::character varying, 'richtext', '31dba47b322b2e5cc4b170e2fbdc8e58b158c43de2e8d1e903fb4470aba2291b'),
        ('OUTBOX_VIDEO_GROUP', NULL::character varying, 'plain', '5bbc3cfd410a1f900191e340bb67f67ef95e4969d40730ad0b8f3368a8ad3a3c'),
        ('OUTBOX_VIDEO_GROUP', NULL::character varying, 'richtext', '0c2cfe7414ad442f39c1ae99ec3bedba1f6e5e758af9240950225b9cb8dd7f44'),
        ('X_SPACE_STARTED', NULL::character varying, 'plain', '43bdbb5e20352d2b496a8d87f6d35b231734c8a85ae0bbe8af02ae1118fad508'),
        ('X_SPACE_STARTED', NULL::character varying, 'richtext', 'ac8c6a55661aa9c8e1874efd07752f3a895f16b278ced60eaad7cedfce24f741')
        ) AS source(template_key, channel_id, format_variant, minijinja_sha256)
    LOOP
        SELECT t.id,
               pg_catalog.encode(pg_catalog.sha256(pg_catalog.convert_to(t.body, 'UTF8')), 'hex') AS sha256,
               backup.body AS original
        INTO target
        FROM public.notification_templates t
        JOIN public.notification_templates_go_backup backup ON backup.id = t.id
        WHERE t.template_key = item.template_key
          AND t.format_variant = item.format_variant
          AND t.channel_id IS NOT DISTINCT FROM item.channel_id;
        IF NOT FOUND THEN
            RAISE EXCEPTION 'notification template %/%/% has no backed up original',
                item.template_key, item.format_variant, item.channel_id;
        END IF;
        IF target.sha256 <> item.minijinja_sha256 THEN
            RAISE EXCEPTION 'notification template %/%/% body sha256 % is not the migrated minijinja template %',
                item.template_key, item.format_variant, item.channel_id, target.sha256, item.minijinja_sha256;
        END IF;
        UPDATE public.notification_templates SET body = target.original WHERE id = target.id;
    END LOOP;
END
$revert$;

DROP TABLE public.notification_templates_go_backup;

COMMIT;
