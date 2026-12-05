BEGIN;
SET LOCAL lock_timeout = '3s';

LOCK TABLE public.notification_templates IN SHARE ROW EXCLUSIVE MODE;

CREATE TABLE public.notification_templates_go_backup (
    id bigint PRIMARY KEY,
    template_key character varying(50) NOT NULL,
    channel_id character varying(64),
    format_variant text NOT NULL,
    body text NOT NULL,
    row_version bigint NOT NULL,
    updated_at timestamp with time zone NOT NULL
);

INSERT INTO public.notification_templates_go_backup (id, template_key, channel_id, format_variant, body, row_version, updated_at)
SELECT id, template_key, channel_id, format_variant, body, row_version, updated_at
FROM public.notification_templates;

REVOKE ALL ON TABLE public.notification_templates_go_backup FROM PUBLIC;

DO $acl$
DECLARE
    item record;
BEGIN
    FOR item IN
        SELECT DISTINCT r.rolname
        FROM pg_catalog.pg_class c
        CROSS JOIN LATERAL pg_catalog.aclexplode(c.relacl) a
        JOIN pg_catalog.pg_roles r ON r.oid = a.grantee
        WHERE c.oid = 'public.notification_templates_go_backup'::regclass
          AND a.grantee <> c.relowner
    LOOP
        EXECUTE format('REVOKE ALL ON TABLE public.notification_templates_go_backup FROM %I', item.rolname);
    END LOOP;
END
$acl$;

DO $convert$
DECLARE
    item record;
    target record;
    converted integer := 0;
BEGIN
    FOR item IN
        SELECT source.template_key, source.channel_id, source.format_variant, source.go_sha256, source.body
        FROM (VALUES
        ('ALARM_DISPATCH_NOTIFICATION', NULL::character varying, 'plain', 'dd35f6f3510ee6367b2eb1043ce28a0d0d1ceea23822f2539a7c280ea7db066b', $tpl${% if is_starting %}🔴 {{ member_name|displayline|mdsafe }} {% if is_premiere %}선행공개{% else %}방송{% endif %} 시작{% elif is_scheduled %}⏰ {{ member_name|displayline|mdsafe }} {% if is_premiere %}선행공개{% else %}방송{% endif %} 예정{% else %}⏰ {{ member_name|displayline|mdsafe }} {% if is_premiere %}선행공개{% else %}방송{% endif %} {{ minutes_until }}분 전{% endif %}
{%- if title|trim %}
{{ "\u200b" }}{{ title|displayline|truncate(64)|mdsafe }}
{%- endif %}
{%- if collab_members %}
콜라보: {{ collab_members|displayline|mdsafe }}
{%- endif %}
{%- if schedule_message %}
{{ "\u200b" }}{{ schedule_message|mdsafe|replace("\r\n", "\n")|replace("\n", "\n\u200b") }}
{%- endif %}
{%- if url %}
{% with link = url|trustedlink %}{% if link %}{{ link }}{% else %}{{ "\u200b" }}{{ url|replace("\n", " ")|replace("\r", " ")|mdsafe }}{% endif %}{% endwith %}
{%- endif %}$tpl$),
        ('ALARM_DISPATCH_NOTIFICATION', NULL::character varying, 'richtext', '5c81050b9fa101ea5a9bec28510d9127cc6c533a341953b98dc9a5a9d3c81527', $tpl${% if is_starting %}🔴 {% with line = member_name|displayline %}{% if line %}**{{ line|mdsafe }}**{% endif %}{% endwith %} {% if is_premiere %}선행공개{% else %}방송{% endif %} 시작{% elif is_scheduled %}⏰ {% with line = member_name|displayline %}{% if line %}**{{ line|mdsafe }}**{% endif %}{% endwith %} {% if is_premiere %}선행공개{% else %}방송{% endif %} 예정{% else %}⏰ {% with line = member_name|displayline %}{% if line %}**{{ line|mdsafe }}**{% endif %}{% endwith %} {% if is_premiere %}선행공개{% else %}방송{% endif %} {{ minutes_until }}분 전{% endif %}
{%- with line = title|displayline %}{% if line %}
{{ line|truncate(64)|mdsafe }}
{%- endif %}{% endwith %}
{%- if collab_members %}
콜라보: {{ collab_members|displayline|mdsafe }}
{%- endif %}
{%- if schedule_message %}
{{ schedule_message|mdsafe|replace("\r\n", "\n") }}
{%- endif %}
{%- if url %}
{% with link = url|trustedlink %}{% if link %}{{ link }}{% else %}{{ url|replace("\n", " ")|replace("\r", " ")|mdsafe }}{% endif %}{% endwith %}
{%- endif %}$tpl$),
        ('ALARM_DISPATCH_NOTIFICATION_GROUP', NULL::character varying, 'plain', '6303b8f0c30b9a1740e000d77ec0173a7f94c1333a689d65bcbd6e921f6cd15f', $tpl${% if is_starting %}🔴 {% if all_premiere %}선행공개{% else %}방송{% endif %} 시작{% else %}⏰ {% if all_premiere %}선행공개{% else %}방송{% endif %} {{ minutes_until }}분 전{% endif %} · {{ entries|length }}개
{%- set names = namespace(value=0) %}
{%- for item in entries %}{% with line = item.member_name|displayline %}{% if line %}{% if names.value %} · {% else %}
{{ "\u200b" }}{% endif %}{{ line|mdsafe }}{% set names.value = names.value + 1 %}{% endif %}{% endwith %}{% endfor %}
{%- for entry in entries %}
{% if loop.index0 > 0 %}──────────{% endif %}
{{ loop.index }} · {% with line = entry.member_name|displayline %}{% if line %}{{ line|mdsafe }} · {% endif %}{% endwith %}{% if entry.is_starting %}{% if entry.is_premiere %}선행공개{% else %}방송{% endif %} 시작{% elif entry.is_scheduled %}{% if entry.is_premiere %}선행공개{% else %}방송{% endif %} 예정{% else %}{% if entry.is_premiere %}선행공개{% else %}방송{% endif %} {{ entry.minutes_until }}분 전{% endif %}
{%- if entry.title|trim %}
{{ "\u200b" }}{{ entry.title|displayline|truncate(64)|mdsafe }}
{%- endif %}
{%- if entry.collab_members %}
콜라보: {{ entry.collab_members|displayline|mdsafe }}
{%- endif %}
{%- if entry.schedule_message %}
{{ "\u200b" }}{{ entry.schedule_message|mdsafe|replace("\r\n", "\n")|replace("\n", "\n\u200b") }}
{%- endif %}
{%- if entry.url %}
{% with link = entry.url|trustedlink %}{% if link %}{{ link }}{% else %}{{ "\u200b" }}{{ entry.url|replace("\n", " ")|replace("\r", " ")|mdsafe }}{% endif %}{% endwith %}
{%- endif %}
{%- endfor %}$tpl$),
        ('ALARM_DISPATCH_NOTIFICATION_GROUP', NULL::character varying, 'richtext', 'a64b07b2f6a3ec2eb78e228dc3ad352390daaa24b757f2859f4b2de766ac9a55', $tpl${% if is_starting %}🔴 **{% if all_premiere %}선행공개{% else %}방송{% endif %} 시작**{% else %}⏰ **{% if all_premiere %}선행공개{% else %}방송{% endif %} {{ minutes_until }}분 전**{% endif %} · {{ entries|length }}개
{%- set names = namespace(value=0) %}
{%- for item in entries %}{% with line = item.member_name|displayline %}{% if line %}{% if names.value %} · {% else %}
{% endif %}{{ line|mdsafe }}{% set names.value = names.value + 1 %}{% endif %}{% endwith %}{% endfor %}
{%- for entry in entries %}
{% if loop.index0 > 0 %}──────────{% endif %}
{% with line = entry.member_name|displayline %}{% if line %}**{{ line|mdsafe }}** · {% endif %}{% endwith %}{% if entry.is_starting %}{% if entry.is_premiere %}선행공개{% else %}방송{% endif %} 시작{% elif entry.is_scheduled %}{% if entry.is_premiere %}선행공개{% else %}방송{% endif %} 예정{% else %}{% if entry.is_premiere %}선행공개{% else %}방송{% endif %} {{ entry.minutes_until }}분 전{% endif %}
{%- with line = entry.title|displayline %}{% if line %}
{{ line|truncate(64)|mdsafe }}
{%- endif %}{% endwith %}
{%- if entry.collab_members %}
콜라보: {{ entry.collab_members|displayline|mdsafe }}
{%- endif %}
{%- if entry.schedule_message %}
{{ entry.schedule_message|mdsafe|replace("\r\n", "\n") }}
{%- endif %}
{%- if entry.url %}
{% with link = entry.url|trustedlink %}{% if link %}{{ link }}{% else %}{{ entry.url|replace("\n", " ")|replace("\r", " ")|mdsafe }}{% endif %}{% endwith %}
{%- endif %}
{%- endfor %}$tpl$),
        ('CELEBRATION_ANNIVERSARY', NULL::character varying, 'plain', '1e9f8bd312b4ae03823313ef4c8a6e64a5268257264286bc103f4a03a1780fc8', $tpl$🎉 {{ member_name|displayline|mdsafe }} 데뷔 {{ years }}주년 축하합니다!{% if channel_id %}
https://youtube.com/channel/{{ channel_id }}{% endif %}$tpl$),
        ('CELEBRATION_ANNIVERSARY', NULL::character varying, 'richtext', '2c92359033da4f3acdba99cafdb2f508fc258579d427e7b24d819a176ca7e4f4', $tpl$🎉 {% with line = member_name|displayline %}{% if line %}**{{ line|mdsafe }}**{% endif %}{% endwith %} 데뷔 {{ years }}주년 축하합니다!{% if channel_id %}
https://youtube.com/channel/{{ channel_id }}{% endif %}$tpl$),
        ('CELEBRATION_BIRTHDAY', NULL::character varying, 'plain', 'e60421ae4aef1ff9be69e6df92277dd1f6a7a19c5174b04223e9cca0b491b890', $tpl$🎂 {{ member_name|displayline|mdsafe }}{% if ordinal > 0 %} {{ ordinal }}번째{% endif %} 생일 축하합니다!{% if channel_id %}
https://youtube.com/channel/{{ channel_id }}{% endif %}$tpl$),
        ('CELEBRATION_BIRTHDAY', NULL::character varying, 'richtext', 'cb46183b0be19ddbd8b0de00c48b0b3ba19f465fabe7fed32d05451d19471868', $tpl$🎂 {% with line = member_name|displayline %}{% if line %}**{{ line|mdsafe }}**{% endif %}{% endwith %}{% if ordinal > 0 %} {{ ordinal }}번째{% endif %} 생일 축하합니다!{% if channel_id %}
https://youtube.com/channel/{{ channel_id }}{% endif %}$tpl$),
        ('CMD_ALARM_ADDED', NULL::character varying, 'plain', '26b5d242c4864a91fe5784913bd94565208579829ca91650c0e255eae72f67f3', $tpl${%- if added -%}
✅ {{ member_name|displayline|mdsafe }} 알람을 설정했습니다.
방송 시작 5분 전에 알립니다.
{%- else -%}
ℹ️ {{ member_name|displayline|mdsafe }} 알람이 이미 설정되어 있습니다.
{%- endif -%}$tpl$),
        ('CMD_ALARM_ADDED', NULL::character varying, 'richtext', 'e18edc4d8efa0169f33b29377ff3779641d7b7810576fddad42d31ba10897d17', $tpl${%- if added -%}
✅ {% with line = member_name|displayline %}{% if line %}**{{ line|mdsafe }}**{% endif %}{% endwith %} 알람을 설정했습니다.
방송 시작 5분 전에 알립니다.
{%- else -%}
ℹ️ {% with line = member_name|displayline %}{% if line %}**{{ line|mdsafe }}**{% endif %}{% endwith %} 알람이 이미 설정되어 있습니다.
{%- endif -%}$tpl$),
        ('CMD_ALARM_CLEARED', NULL::character varying, 'plain', '365141cc252ee53103904f2d691ef66bdcd0d075fbf985ec1848a5a09f85fe9f', $tpl${%- if count == 0 -%}
🔔 설정된 알람이 없습니다.
{%- else -%}
✅ 알람 {{ count }}개를 모두 해제했습니다.
{%- endif -%}$tpl$),
        ('CMD_ALARM_CLEARED', NULL::character varying, 'richtext', '365141cc252ee53103904f2d691ef66bdcd0d075fbf985ec1848a5a09f85fe9f', $tpl${%- if count == 0 -%}
🔔 설정된 알람이 없습니다.
{%- else -%}
✅ 알람 {{ count }}개를 모두 해제했습니다.
{%- endif -%}$tpl$),
        ('CMD_ALARM_LIST', NULL::character varying, 'plain', '506c520df87feb0f891fa0790b8bb3e18b0c067c01a94ef7f182ce60ae35b558', $tpl${%- if count == 0 -%}
🔔 설정된 알람이 없습니다.
예) {{ prefix|mdescape }}알람 추가 페코라
{%- else -%}
🔔 설정된 알람 · {{ count }}개
{%- for alarm in alarms %}
{% if loop.index0 == 0 %}
{% endif %}{{ loop.index }} · {{ alarm.member_name|displayline|mdsafe }}{% if alarm.types_label %} ({{ alarm.types_label|displayline|mdsafe }}){% endif %}
{%- endfor -%}
{%- endif -%}$tpl$),
        ('CMD_ALARM_LIST', NULL::character varying, 'richtext', '961ee99658b76f886cdba3372cb5a270048482327442918e06e6a59142ff5a92', $tpl${%- if count == 0 -%}
🔔 설정된 알람이 없습니다.
예) {{ prefix|mdescape }}알람 추가 페코라
{%- else -%}
🔔 **설정된 알람** · {{ count }}개
{%- for alarm in alarms %}
{% if loop.index0 == 0 %}
{% endif %}· {{ alarm.member_name|displayline|mdsafe }}{% if alarm.types_label %} ({{ alarm.types_label|displayline|mdsafe }}){% endif %}
{%- endfor -%}
{%- endif -%}$tpl$),
        ('CMD_ALARM_REMOVED', NULL::character varying, 'plain', 'a32a8f9df45e518f651bcb7c02fbaccc90280f69a107732711f7b6687569a27d', $tpl${%- if removed -%}
✅ {{ member_name|displayline|mdsafe }} 알람을 해제했습니다.
{%- else -%}
ℹ️ {{ member_name|displayline|mdsafe }} 알람이 설정되어 있지 않습니다.
{%- endif -%}$tpl$),
        ('CMD_ALARM_REMOVED', NULL::character varying, 'richtext', '2393277d24bb736c00ba758ca9da74c5a407d06b048188ee1f7f0f15520c8ff2', $tpl${%- if removed -%}
✅ {% with line = member_name|displayline %}{% if line %}**{{ line|mdsafe }}**{% endif %}{% endwith %} 알람을 해제했습니다.
{%- else -%}
ℹ️ {% with line = member_name|displayline %}{% if line %}**{{ line|mdsafe }}**{% endif %}{% endwith %} 알람이 설정되어 있지 않습니다.
{%- endif -%}$tpl$),
        ('CMD_AMBIGUOUS_MEMBER', NULL::character varying, 'plain', '4781568475ad20a790edcc9179c5ee173e8a91a41f9f15810e0f9ec4188489b6', $tpl$같은 이름의 멤버가 여러 명 있습니다.
{% for item in candidates %}{{ item.index }} · {{ item.name|displayline|mdsafe }}
{% endfor %}
예) {{ "%s%s %s"|format(prefix, command_example, first_name|displayline)|mdescape }}$tpl$),
        ('CMD_AMBIGUOUS_MEMBER', NULL::character varying, 'richtext', 'e77c01cb5abed4b45bb6002b1aa34d98a25872181884390dc09baa614a2a37dc', $tpl$같은 이름의 멤버가 여러 명 있습니다.
{% for item in candidates %}· {{ item.name|displayline|mdsafe }}
{% endfor %}
예) {{ "%s%s %s"|format(prefix, command_example, first_name|displayline)|mdescape }}$tpl$),
        ('CMD_CALENDAR', NULL::character varying, 'plain', '4585216d277bb73391ee3fd9882dc3aff1ae2671870d23ee4db2ef579c01adde', $tpl${%- if count == 0 -%}
📅 {{ year }}년 {{ month }}월 등록된 기념일이 없습니다.
{%- else -%}
📅 {{ year }}년 {{ month }}월 기념일 · {{ count }}개
{%- for day2 in days %}
{% if loop.index0 > 0 %}──────────{% endif %}
[{{ "%02d/%02d"|format(day2.month, day2.day) }}]
{%- for item in day2.entries %}
{% if item.is_birthday %}🎂 {{ item.name|displayline|mdsafe }} 생일{% else %}🎉 {{ item.name|displayline|mdsafe }} 데뷔 {{ item.years }}주년{% endif %}
{%- endfor %}
{%- endfor %}
{%- endif -%}$tpl$),
        ('CMD_CALENDAR', NULL::character varying, 'richtext', 'a4fa385a77b460e29c53e75dadf37b0b94b94c1dbc9906f14d089931bb178444', $tpl${%- if count == 0 -%}
📅 {{ year }}년 {{ month }}월 등록된 기념일이 없습니다.
{%- else -%}
📅 **{{ year }}년 {{ month }}월 기념일** · {{ count }}개
{%- for day2 in days %}
{% if loop.index0 > 0 %}──────────{% endif %}
**{{ "%02d/%02d"|format(day2.month, day2.day) }}**
{%- for item in day2.entries %}
{% if item.is_birthday %}🎂 {{ item.name|displayline|mdsafe }} 생일{% else %}🎉 {{ item.name|displayline|mdsafe }} 데뷔 {{ item.years }}주년{% endif %}
{%- endfor %}
{%- endfor %}
{%- endif -%}$tpl$),
        ('CMD_CHANNEL_SCHEDULE', NULL::character varying, 'plain', '257a1ef075495982600a77784f142c6b0ab0d34a0480da68676804c4a3c2f9f6', $tpl${%- if not channel_name -%}
❌ 채널 정보를 찾을 수 없습니다.
{%- elif count == 0 -%}
📅 {{ channel_name|displayline|mdsafe }}: {{ days }}일 이내 예정된 방송이 없습니다.
{%- else -%}
📅 {{ channel_name|displayline|mdsafe }} 일정 · {{ count }}개 · {{ days }}일 이내
{%- for stream in streams %}{% if loop.index0 == 0 %}
{% if stream.is_live %}지금 방송 중{% else %}다음: {{ stream.time_info|mdsafe }}{% endif %}{% endif %}{% endfor %}
{%- if count > streams|length %}
전체 {{ count }}개 중 {{ streams|length }}개 표시
{%- endif %}
{%- for stream in streams %}
{% if loop.index0 > 0 %}──────────{% endif %}
{{ loop.index }} · {% if stream.is_live %}🔴 방송 중{% else %}{{ stream.time_info|mdsafe }}{% endif %}
{%- if stream.title|trim %}
{{ "\u200b" }}{{ stream.title|displayline|truncate(64)|mdsafe }}
{%- endif %}
{%- if stream.collab_members %}
콜라보: {{ stream.collab_members|displayline|mdsafe }}
{%- endif %}
{%- if stream.url %}
{{ stream.url }}
{%- endif %}
{%- endfor -%}
{%- endif -%}$tpl$),
        ('CMD_CHANNEL_SCHEDULE', NULL::character varying, 'richtext', '4d5bb825c0d9584ec54f05ad5a4a2409da871e18fa1f978d5cc9e53b990371ac', $tpl${%- if not channel_name|displayline -%}
❌ 채널 정보를 찾을 수 없습니다.
{%- elif count == 0 -%}
📅 {% with line = channel_name|displayline %}{% if line %}**{{ line|mdsafe }}**{% endif %}{% endwith %}: {{ days }}일 이내 예정된 방송이 없습니다.
{%- else -%}
📅 {% with line = channel_name|displayline %}{% if line %}**{{ line|mdsafe }}**{% endif %}{% endwith %} 일정 · {{ count }}개 · {{ days }}일 이내
{%- for stream in streams %}{% if loop.index0 == 0 %}
{% if stream.is_live %}지금 방송 중{% else %}다음: {{ stream.time_info|mdsafe }}{% endif %}{% endif %}{% endfor %}
{%- if count > streams|length %}
전체 {{ count }}개 중 {{ streams|length }}개 표시
{%- endif %}
{%- for stream in streams %}
{% if loop.index0 > 0 %}──────────{% endif %}
{% if stream.is_live %}🔴 **방송 중**{% else %}**{{ stream.time_info|mdsafe }}**{% endif %}
{%- with line = stream.title|displayline %}{% if line %}
{{ line|truncate(64)|mdsafe }}
{%- endif %}{% endwith %}
{%- if stream.collab_members %}
콜라보: {{ stream.collab_members|displayline|mdsafe }}
{%- endif %}
{%- if stream.url %}
{{ stream.url }}
{%- endif %}
{%- endfor -%}
{%- endif -%}$tpl$),
        ('CMD_HELP', NULL::character varying, 'plain', 'f939e6fc2b9ab09426c901b9abc1e498ad9bd5791879760021730215d8403ef7', $tpl$홀로라이브 봇 명령어

[방송]
{{ prefix|mdescape }}라이브 - 방송 중 목록
{{ prefix|mdescape }}라이브 [멤버명] - 멤버 라이브 확인
{{ prefix|mdescape }}예정 - 예정 방송 목록
{{ prefix|mdescape }}예정 [멤버명] - 멤버 예정 방송
{{ prefix|mdescape }}멤버 [이름] - 일주일 이내 방송 일정
{{ prefix|mdescape }}방송시간 [멤버명] [N일] - 방송 시간 합계(기본 7일)
{{ prefix|mdescape }}스케쥴 [멤버명] - 이번 주 일정 포스터

[방송 이력]
{{ prefix|mdescape }}방송이력/방송기록 [멤버명] [타입] - 종료된 방송 이력
{{ prefix|mdescape }}방송이력 경마 30 - 최근 30일 경마
{{ prefix|mdescape }}방송기록 페코라 게임 - 멤버·타입 필터
{{ prefix|mdescape }}방송이력 카테고리:게임 14일 개수:10 - 타입·기간·개수
타입: 게임/잡담/노래/ASMR/멤버십/이벤트/경마/동시시청/뉴스/기타/미분류
{{ prefix|mdescape }}방송이력 썸네일 [video_id] - 종료 방송 썸네일

[멤버]
{{ prefix|mdescape }}멤버 - 전체 멤버 목록
{{ prefix|mdescape }}정보 [멤버명] - 프로필 조회

[알람]
{{ prefix|mdescape }}알람 추가 [멤버명]
{{ prefix|mdescape }}알람 제거 [멤버명]
{{ prefix|mdescape }}알람 목록
{{ prefix|mdescape }}알람 초기화

[기념일]
{{ prefix|mdescape }}기념일 - 이번 달 생일·주년
{{ prefix|mdescape }}기념일 다음달 / 저번달

[기타]
{{ prefix|mdescape }}도움말 - 도움말$tpl$),
        ('CMD_HELP', NULL::character varying, 'richtext', 'e05566625942bde4d12a438a5304c26d001c30b95e147462232130034a1f8607', $tpl$**홀로라이브 봇 명령어**

**방송**
{{ prefix|mdescape }}라이브 - 방송 중 목록
{{ prefix|mdescape }}라이브 [멤버명] - 멤버 라이브 확인
{{ prefix|mdescape }}예정 - 예정 방송 목록
{{ prefix|mdescape }}예정 [멤버명] - 멤버 예정 방송
{{ prefix|mdescape }}멤버 [이름] - 일주일 이내 방송 일정
{{ prefix|mdescape }}방송시간 [멤버명] [N일] - 방송 시간 합계(기본 7일)
{{ prefix|mdescape }}스케쥴 [멤버명] - 이번 주 일정 포스터

**방송 이력**
{{ prefix|mdescape }}방송이력/방송기록 [멤버명] [타입] - 종료된 방송 이력
{{ prefix|mdescape }}방송이력 경마 30 - 최근 30일 경마
{{ prefix|mdescape }}방송기록 페코라 게임 - 멤버·타입 필터
{{ prefix|mdescape }}방송이력 카테고리:게임 14일 개수:10 - 타입·기간·개수
타입: 게임/잡담/노래/ASMR/멤버십/이벤트/경마/동시시청/뉴스/기타/미분류
{{ prefix|mdescape }}방송이력 썸네일 [video_id] - 종료 방송 썸네일

**멤버**
{{ prefix|mdescape }}멤버 - 전체 멤버 목록
{{ prefix|mdescape }}정보 [멤버명] - 프로필 조회

**알람**
{{ prefix|mdescape }}알람 추가 [멤버명]
{{ prefix|mdescape }}알람 제거 [멤버명]
{{ prefix|mdescape }}알람 목록
{{ prefix|mdescape }}알람 초기화

**기념일**
{{ prefix|mdescape }}기념일 - 이번 달 생일·주년
{{ prefix|mdescape }}기념일 다음달 / 저번달

**기타**
{{ prefix|mdescape }}도움말 - 도움말$tpl$),
        ('CMD_LIVE_STREAMS', NULL::character varying, 'plain', '9d12295e059ea355e701919fa761a9d7d95c1275b938aba4328f820e4ec0fdfa', $tpl${%- if count == 0 -%}
현재 방송 중인 멤버가 없습니다.
{%- else -%}
🔴 방송 중 · {{ count }}개
{%- set names = namespace(value=0) %}
{%- for item in streams %}{% with line = item.channel_name|displayline %}{% if line %}{% if names.value %} · {% else %}
{{ "\u200b" }}{% endif %}{{ line|mdsafe }}{% set names.value = names.value + 1 %}{% endif %}{% endwith %}{% endfor %}
{%- if count > streams|length %}
전체 {{ count }}개 중 {{ streams|length }}개 표시
{%- endif %}
{%- for stream in streams %}
{% if loop.index0 > 0 %}──────────{% endif %}
{{ loop.index }} · {{ stream.channel_name|displayline|mdsafe }}{%- if stream.elapsed %} · {{ stream.elapsed }}{%- endif %}
{%- if stream.title|trim %}
{{ "\u200b" }}{{ stream.title|displayline|truncate(64)|mdsafe }}
{%- endif %}
{%- if stream.collab_members %}
콜라보: {{ stream.collab_members|displayline|mdsafe }}
{%- endif %}
{%- if stream.url %}
{{ stream.url }}
{%- endif %}
{%- endfor -%}
{%- endif -%}$tpl$),
        ('CMD_LIVE_STREAMS', NULL::character varying, 'richtext', 'd98a558398b5dd754fa4ba6ead4a6070f52667e10cc89966a7e5fb962d70e894', $tpl${%- if count == 0 -%}
현재 방송 중인 멤버가 없습니다.
{%- else -%}
🔴 **방송 중** · {{ count }}개
{%- set names = namespace(value=0) %}
{%- for item in streams %}{% with line = item.channel_name|displayline %}{% if line %}{% if names.value %} · {% else %}
{% endif %}{{ line|mdsafe }}{% set names.value = names.value + 1 %}{% endif %}{% endwith %}{% endfor %}
{%- if count > streams|length %}
전체 {{ count }}개 중 {{ streams|length }}개 표시
{%- endif %}
{%- for stream in streams %}
{% if loop.index0 > 0 %}──────────{% endif %}
{% with line = stream.channel_name|displayline %}{% if line %}**{{ line|mdsafe }}**{% endif %}{% endwith %}{%- if stream.elapsed %} · {{ stream.elapsed }}{%- endif %}
{%- with line = stream.title|displayline %}{% if line %}
{{ line|truncate(64)|mdsafe }}
{%- endif %}{% endwith %}
{%- if stream.collab_members %}
콜라보: {{ stream.collab_members|displayline|mdsafe }}
{%- endif %}
{%- if stream.url %}
{{ stream.url }}
{%- endif %}
{%- endfor -%}
{%- endif -%}$tpl$),
        ('CMD_MEMBER_DIRECTORY', NULL::character varying, 'plain', 'b402447aa6a84014435f266f676e64c4188b215c171d4945de74b0ee266a31c0', $tpl${%- if groups|length == 0 -%}
👤 등록된 멤버가 없습니다.
{%- else -%}
👤 멤버 목록 · {{ total }}명
{%- for group in groups %}
{% if loop.index0 > 0 %}──────────{% endif %}
[{{ group.group_name|displayline|mdsafe }}]
{%- for item in group.members %}
{%- if item.primary or item.secondary %}
· {% if item.show_both %}{{ item.primary|displayline|mdsafe }} ({{ item.secondary|displayline|mdsafe }}){% elif item.primary %}{{ item.primary|displayline|mdsafe }}{% elif item.secondary %}{{ item.secondary|displayline|mdsafe }}{% endif %}
{%- endif %}
{%- endfor %}
{%- endfor %}
{%- endif -%}$tpl$),
        ('CMD_MEMBER_DIRECTORY', NULL::character varying, 'richtext', 'a0ff062cd3f6934f2416baebadd64382461d2586f4c7b2d3295997b253140e8a', $tpl${%- if groups|length == 0 -%}
👤 등록된 멤버가 없습니다.
{%- else -%}
👤 **멤버 목록** · {{ total }}명
{%- for group in groups %}
{% if loop.index0 > 0 %}──────────{% endif %}
{% with line = group.group_name|displayline %}{% if line %}**{{ line|mdsafe }}**{% endif %}{% endwith %}
{%- for item in group.members %}
{%- if item.primary|displayline or item.secondary|displayline %}
· {% if item.show_both and item.primary|displayline and item.secondary|displayline %}{{ item.primary|displayline|mdsafe }} ({{ item.secondary|displayline|mdsafe }}){% elif item.primary|displayline %}{{ item.primary|displayline|mdsafe }}{% elif item.secondary|displayline %}{{ item.secondary|displayline|mdsafe }}{% endif %}
{%- endif %}
{%- endfor %}
{%- endfor %}
{%- endif -%}$tpl$),
        ('CMD_MEMBER_NO_UPCOMING', NULL::character varying, 'plain', 'e56da0c5dbf0c06a55279b3c2c335bb693a033e240fa6511e45f2d078b3448bf', $tpl$📅 {{ member_name|displayline|mdsafe }}: {{ hours }}시간 이내 예정된 방송이 없습니다.$tpl$),
        ('CMD_MEMBER_NO_UPCOMING', NULL::character varying, 'richtext', '7cd80cc694e54bb4f987d7aae8e019e385e530defc8999c7a23d95c02a1aabaa', $tpl$📅 {% with line = member_name|displayline %}{% if line %}**{{ line|mdsafe }}**{% endif %}{% endwith %}: {{ hours }}시간 이내 예정된 방송이 없습니다.$tpl$),
        ('CMD_MEMBER_NOT_FOUND', NULL::character varying, 'plain', 'd4106a52011dc44685ca7cf59153fcc09b3db680217d014e1f953548c8b0d125', $tpl$❌ '{{ member_name|displayline|mdsafe }}' 멤버를 찾을 수 없습니다.$tpl$),
        ('CMD_MEMBER_NOT_FOUND', NULL::character varying, 'richtext', 'd4106a52011dc44685ca7cf59153fcc09b3db680217d014e1f953548c8b0d125', $tpl$❌ '{{ member_name|displayline|mdsafe }}' 멤버를 찾을 수 없습니다.$tpl$),
        ('CMD_MEMBER_NOT_LIVE', NULL::character varying, 'plain', 'e99005a6814f8bf851bcd5ca4d284a3a2d6a73459e5e00c19f62034f04c67722', $tpl${{ "\u200b" }}{{ member_name|displayline|mdsafe }}: 현재 방송 중이 아닙니다.$tpl$),
        ('CMD_MEMBER_NOT_LIVE', NULL::character varying, 'richtext', '0a81284b1bef0bda6ce7b8dd08317c8b557208ac3e2040a5dc4cb4ec970e7b4f', $tpl${% with line = member_name|displayline %}{% if line %}**{{ line|mdsafe }}**{% endif %}{% endwith %}: 현재 방송 중이 아닙니다.$tpl$),
        ('CMD_PROFILE', NULL::character varying, 'plain', '0693585529fa6f7ee2a1b5cecc18e7554ae26ba78a2291d1be9728f42d2e1cd7', $tpl${%- if names|length == 0 -%}
👤 멤버 정보
{%- else -%}
👤 {{ names[0]|displayline|mdsafe }}
{%- if names|length > 1 %}
별칭: {{ names[1:]|join(" / ")|displayline|mdsafe }}
{%- endif %}
{%- endif %}
{%- if catchphrase %}
"{{ catchphrase|displayline|mdsafe }}"
{%- endif %}
{%- if summary %}

{{ "\u200b" }}{{ summary|mdsafe|replace("\r\n", "\n")|replace("\n", "\n\u200b") }}
{%- endif %}
{%- if highlights %}

[하이라이트]
{%- for item in highlights %}
· {{ item|displayline|mdsafe }}
{%- endfor %}
{%- endif %}
{%- if data_rows %}

[프로필]
{%- for item in data_rows %}
{%- if item.multiline %}
{{ item.label|displayline|mdsafe }}:
{{ "\u200b" }}{{ item.value|mdsafe|replace("\r\n", "\n")|replace("\n", "\n\u200b") }}
{%- else %}
{{ item.label|displayline|mdsafe }}: {{ item.value|displayline|mdsafe }}
{%- endif %}
{%- endfor %}
{%- endif %}
{%- if social_links %}

[링크]
{%- for link in social_links %}
{% if loop.index0 > 0 %}
{% endif %}{{ link.label|displayline|mdsafe }}
{{ link.url }}
{%- endfor %}
{%- endif %}
{%- if official_url %}

공식 프로필
{{ official_url }}
{%- endif -%}$tpl$),
        ('CMD_PROFILE', NULL::character varying, 'richtext', '6fca0315639e7a4660b8d28bc8cf31db5317345cbab55c938c5b9261e55dba4e', $tpl${%- if names|length == 0 -%}
👤 **멤버 정보**
{%- else -%}
👤 {% with line = names[0]|displayline %}{% if line %}**{{ line|mdsafe }}**{% else %}**멤버 정보**{% endif %}{% endwith %}
{%- if names|length > 1 %}
별칭: {{ names[1:]|join(" / ")|displayline|mdsafe }}
{%- endif %}
{%- endif %}
{%- with line = catchphrase|displayline %}{% if line %}
*"{{ line|mdsafe }}"*
{%- endif %}{% endwith %}
{%- if summary %}

{{ summary|mdsafe|replace("\r\n", "\n") }}
{%- endif %}
{%- if highlights %}

**하이라이트**
{%- for item in highlights %}
· {{ item|displayline|mdsafe }}
{%- endfor %}
{%- endif %}
{%- if data_rows %}

**프로필**
{%- for item in data_rows %}
{%- if item.multiline %}
{{ item.label|displayline|mdsafe }}:
{{ item.value|mdsafe|replace("\r\n", "\n") }}
{%- else %}
{{ item.label|displayline|mdsafe }}: {{ item.value|displayline|mdsafe }}
{%- endif %}
{%- endfor %}
{%- endif %}
{%- if social_links %}

**링크**
{%- for link in social_links %}
{% if loop.index0 > 0 %}
{% endif %}{{ link.label|displayline|mdsafe }}
{{ link.url }}
{%- endfor %}
{%- endif %}
{%- if official_url %}

**공식 프로필**
{{ official_url }}
{%- endif -%}$tpl$),
        ('CMD_UPCOMING_STREAMS', NULL::character varying, 'plain', '96f7d844304bc5c93843e9490d99ce603235ab02075527c382206581f14aac71', $tpl${%- if count == 0 -%}
📅 {{ hours }}시간 이내 예정된 방송이 없습니다.
{%- else -%}
📅 예정 방송 · {{ count }}개 · {{ hours }}시간 이내
{%- for stream in streams %}{% if loop.index0 == 0 %}
다음: {% with line = stream.channel_name|displayline %}{% if line %}{{ line|mdsafe }} · {% endif %}{% endwith %}{{ stream.time_info|mdsafe }}{% endif %}{% endfor %}
{%- if count > streams|length %}
전체 {{ count }}개 중 {{ streams|length }}개 표시
{%- endif %}
{%- for stream in streams %}
{% if loop.index0 > 0 %}──────────{% endif %}
{{ loop.index }} · {% with line = stream.channel_name|displayline %}{% if line %}{{ line|mdsafe }} · {% endif %}{% endwith %}{{ stream.time_info|mdsafe }}
{%- if stream.title|trim %}
{{ "\u200b" }}{{ stream.title|displayline|truncate(64)|mdsafe }}
{%- endif %}
{%- if stream.collab_members %}
콜라보: {{ stream.collab_members|displayline|mdsafe }}
{%- endif %}
{%- if stream.url %}
{{ stream.url }}
{%- endif %}
{%- endfor -%}
{%- endif -%}$tpl$),
        ('CMD_UPCOMING_STREAMS', NULL::character varying, 'richtext', 'ae176a8b7aa735a0ff94dfa5fc13c2024f441139c43230757566761c437a299d', $tpl${%- if count == 0 -%}
📅 {{ hours }}시간 이내 예정된 방송이 없습니다.
{%- else -%}
📅 **예정 방송** · {{ count }}개 · {{ hours }}시간 이내
{%- for stream in streams %}{% if loop.index0 == 0 %}
다음: {% with line = stream.channel_name|displayline %}{% if line %}{{ line|mdsafe }} · {% endif %}{% endwith %}{{ stream.time_info|mdsafe }}{% endif %}{% endfor %}
{%- if count > streams|length %}
전체 {{ count }}개 중 {{ streams|length }}개 표시
{%- endif %}
{%- for stream in streams %}
{% if loop.index0 > 0 %}──────────{% endif %}
{% with line = stream.channel_name|displayline %}{% if line %}**{{ line|mdsafe }}** · {% endif %}{% endwith %}{{ stream.time_info|mdsafe }}
{%- with line = stream.title|displayline %}{% if line %}
{{ line|truncate(64)|mdsafe }}
{%- endif %}{% endwith %}
{%- if stream.collab_members %}
콜라보: {{ stream.collab_members|displayline|mdsafe }}
{%- endif %}
{%- if stream.url %}
{{ stream.url }}
{%- endif %}
{%- endfor -%}
{%- endif -%}$tpl$),
        ('OUTBOX_COMMUNITY', NULL::character varying, 'plain', '4d98ae53fd0511697792afbb38485900037b82f4bee6eae33098a4be5cc44132', $tpl$🔔 {{ member_name|displayline|mdsafe }} 커뮤니티 글
{%- if content_text|trim %}
{{ "\u200b" }}{{ content_text|displayline|truncate(100)|mdsafe }}
{%- endif %}
{%- if url %}
{{ url }}
{%- endif %}$tpl$),
        ('OUTBOX_COMMUNITY', NULL::character varying, 'richtext', 'aa5bce4cc60cdfa06b15e810086570e782a95bf59fc857faa7e3bd5f8b372545', $tpl$🔔 {% with line = member_name|displayline %}{% if line %}**{{ line|mdsafe }}**{% endif %}{% endwith %} 커뮤니티 글
{%- with line = content_text|displayline %}{% if line %}
{{ line|truncate(100)|mdsafe }}
{%- endif %}{% endwith %}
{%- if url %}
{{ url }}
{%- endif %}$tpl$),
        ('OUTBOX_COMMUNITY_GROUP', NULL::character varying, 'plain', '89762d950e901fbe12dd42a86f5d266d991d91bff994733ca9df8499f5a976d7', $tpl$🔔 {{ member_name|displayline|mdsafe }} 커뮤니티 글 · {{ count }}개
{%- set n = namespace(value=0) %}
{%- for item in items %}
{%- if item.content_text|trim or item.url %}
{% if n.value > 0 %}──────────{% endif %}
{% set n.value = n.value + 1 -%}
{{ n.value }} · {% if item.content_text|trim %}{{ item.content_text|displayline|truncate(100)|mdsafe }}{% else %}커뮤니티 글{% endif %}
{%- if item.url %}
{{ item.url }}
{%- endif %}
{%- endif %}
{%- endfor %}
{%- if n.value != count %}

전체 {{ count }}개 중 {{ n.value }}개 표시
{%- endif %}$tpl$),
        ('OUTBOX_COMMUNITY_GROUP', NULL::character varying, 'richtext', 'efbb166c6c4a60fc4e8066b54067791e6efc4722bf2c7e79eedbf220bbc2f400', $tpl$🔔 {% with line = member_name|displayline %}{% if line %}**{{ line|mdsafe }}**{% endif %}{% endwith %} 커뮤니티 글 · {{ count }}개
{%- set n = namespace(value=0) %}
{%- for item in items %}
{%- if item.content_text|displayline or item.url %}
{% if n.value > 0 %}──────────{% endif %}
{% set n.value = n.value + 1 -%}
{% with line = item.content_text|displayline %}{% if line %}{{ line|truncate(100)|mdsafe }}{% else %}커뮤니티 글{% endif %}{% endwith %}
{%- if item.url %}
{{ item.url }}
{%- endif %}
{%- endif %}
{%- endfor %}
{%- if n.value != count %}

전체 {{ count }}개 중 {{ n.value }}개 표시
{%- endif %}$tpl$),
        ('OUTBOX_SHORTS', NULL::character varying, 'plain', '06fb4beb1abc421f30cc731fc867d17fcb2b6ac283cab1aed90a6f5a29a1fb85', $tpl$🔔 {{ member_name|displayline|mdsafe }} 새 쇼츠
{%- if title|trim %}
{{ "\u200b" }}{{ title|displayline|truncate(64)|mdsafe }}
{%- endif %}
{%- if url %}
{{ url }}
{%- endif %}$tpl$),
        ('OUTBOX_SHORTS', NULL::character varying, 'richtext', '38db386ab46be8f0baa9baffc9f699f1b865b13df6badda8766a47282c624fb2', $tpl$🔔 {% with line = member_name|displayline %}{% if line %}**{{ line|mdsafe }}**{% endif %}{% endwith %} 새 쇼츠
{%- with line = title|displayline %}{% if line %}
{{ line|truncate(64)|mdsafe }}
{%- endif %}{% endwith %}
{%- if url %}
{{ url }}
{%- endif %}$tpl$),
        ('OUTBOX_SHORTS_GROUP', NULL::character varying, 'plain', 'c57b57b54dd29d3599806b62028c1a0a2af580acb19cf0fedc3a13ca078aaf89', $tpl$🔔 {{ member_name|displayline|mdsafe }} 새 쇼츠 · {{ count }}개
{%- set n = namespace(value=0) %}
{%- for item in items %}
{%- if item.title|trim or item.url %}
{% if n.value > 0 %}──────────{% endif %}
{% set n.value = n.value + 1 -%}
{{ n.value }} · {% if item.title|trim %}{{ item.title|displayline|truncate(64)|mdsafe }}{% else %}쇼츠{% endif %}
{%- if item.url %}
{{ item.url }}
{%- endif %}
{%- endif %}
{%- endfor %}
{%- if n.value != count %}

전체 {{ count }}개 중 {{ n.value }}개 표시
{%- endif %}$tpl$),
        ('OUTBOX_SHORTS_GROUP', NULL::character varying, 'richtext', '4f76496ed56a8fbc8a0e29862d80c7ff06b4ce06f4face80df127946f4c3846d', $tpl$🔔 {% with line = member_name|displayline %}{% if line %}**{{ line|mdsafe }}**{% endif %}{% endwith %} 새 쇼츠 · {{ count }}개
{%- set n = namespace(value=0) %}
{%- for item in items %}
{%- if item.title|displayline or item.url %}
{% if n.value > 0 %}──────────{% endif %}
{% set n.value = n.value + 1 -%}
{% with line = item.title|displayline %}{% if line %}{{ line|truncate(64)|mdsafe }}{% else %}쇼츠{% endif %}{% endwith %}
{%- if item.url %}
{{ item.url }}
{%- endif %}
{%- endif %}
{%- endfor %}
{%- if n.value != count %}

전체 {{ count }}개 중 {{ n.value }}개 표시
{%- endif %}$tpl$),
        ('OUTBOX_VIDEO', NULL::character varying, 'plain', '8cf9f13621837c8bf96e695ddc6ffa48021c4cef262250def438c3b65f033940', $tpl${% if kind == "LIVE_STREAM" %}🔴 {{ member_name|displayline|mdsafe }} 방송 시작{% elif is_upcoming_premiere %}🔔 {{ member_name|displayline|mdsafe }} {{ minutes_until_premiere }}분 후 공개 예정{% elif is_premiere %}🔔 {{ member_name|displayline|mdsafe }} 최초공개{% else %}🔔 {{ member_name|displayline|mdsafe }} 새 영상{% endif %}
{%- if title|trim %}
{{ "\u200b" }}{{ title|displayline|truncate(64)|mdsafe }}
{%- endif %}
{%- if url %}
{{ url }}
{%- endif %}$tpl$),
        ('OUTBOX_VIDEO', NULL::character varying, 'richtext', '18f9f6afe9068e89a710877029c95c2c870fbd96cff1ec3a3b0d593be06a1d20', $tpl${% if kind == "LIVE_STREAM" %}🔴 {% with line = member_name|displayline %}{% if line %}**{{ line|mdsafe }}**{% endif %}{% endwith %} 방송 시작{% elif is_upcoming_premiere %}🔔 {% with line = member_name|displayline %}{% if line %}**{{ line|mdsafe }}**{% endif %}{% endwith %} {{ minutes_until_premiere }}분 후 공개 예정{% elif is_premiere %}🔔 {% with line = member_name|displayline %}{% if line %}**{{ line|mdsafe }}**{% endif %}{% endwith %} 최초공개{% else %}🔔 {% with line = member_name|displayline %}{% if line %}**{{ line|mdsafe }}**{% endif %}{% endwith %} 새 영상{% endif %}
{%- with line = title|displayline %}{% if line %}
{{ line|truncate(64)|mdsafe }}
{%- endif %}{% endwith %}
{%- if url %}
{{ url }}
{%- endif %}$tpl$),
        ('OUTBOX_VIDEO_GROUP', NULL::character varying, 'plain', '67e1906c059dd2306832a539395e80f2b7078c41360511c9f98ee94a3fdada11', $tpl${% if kind == "LIVE_STREAM" %}🔴 {{ member_name|displayline|mdsafe }} 방송 시작{% elif kind == "NEW_VIDEO" %}🔔 {{ member_name|displayline|mdsafe }} 새 영상{% else %}🔔 {{ member_name|displayline|mdsafe }} 알림{% endif %} · {{ count }}개
{%- set n = namespace(value=0) %}
{%- for item in items %}
{%- if item.title|trim or item.url %}
{% if n.value > 0 %}──────────{% endif %}
{% set n.value = n.value + 1 -%}
{{ n.value }} · {% if item.title|trim %}{{ item.title|displayline|truncate(64)|mdsafe }}{% else %}영상{% endif %}
{%- if item.url %}
{{ item.url }}
{%- endif %}
{%- endif %}
{%- endfor %}
{%- if n.value != count %}

전체 {{ count }}개 중 {{ n.value }}개 표시
{%- endif %}$tpl$),
        ('OUTBOX_VIDEO_GROUP', NULL::character varying, 'richtext', '851716454ec077be8a0cbd183b9bdfcbc0e3811c9d3a08f9dc145d0a84380ebd', $tpl${% if kind == "LIVE_STREAM" %}🔴 {% with line = member_name|displayline %}{% if line %}**{{ line|mdsafe }}**{% endif %}{% endwith %} 방송 시작{% elif kind == "NEW_VIDEO" %}🔔 {% with line = member_name|displayline %}{% if line %}**{{ line|mdsafe }}**{% endif %}{% endwith %} 새 영상{% else %}🔔 {% with line = member_name|displayline %}{% if line %}**{{ line|mdsafe }}**{% endif %}{% endwith %} 알림{% endif %} · {{ count }}개
{%- set n = namespace(value=0) %}
{%- for item in items %}
{%- if item.title|displayline or item.url %}
{% if n.value > 0 %}──────────{% endif %}
{% set n.value = n.value + 1 -%}
{% with line = item.title|displayline %}{% if line %}{{ line|truncate(64)|mdsafe }}{% else %}영상{% endif %}{% endwith %}
{%- if item.url %}
{{ item.url }}
{%- endif %}
{%- endif %}
{%- endfor %}
{%- if n.value != count %}

전체 {{ count }}개 중 {{ n.value }}개 표시
{%- endif %}$tpl$),
        ('X_SPACE_STARTED', NULL::character varying, 'plain', '6ec765a59758d618f207ef7ee468aa2cc6016f2486195826b3d4ba46f3f01352', $tpl$🔴 {{ member_name|displayline|mdsafe }} 스페이스 시작
{%- if title|trim %}
{{ "\u200b" }}{{ title|displayline|truncate(64)|mdsafe }}
{%- endif %}
{%- if url %}
{{ url }}
{%- endif %}$tpl$),
        ('X_SPACE_STARTED', NULL::character varying, 'richtext', '28a55936520ecd0c21a38dda96bb98e6d761be6c4511d1779d0b33df005a3cb8', $tpl$🔴 {% with line = member_name|displayline %}{% if line %}**{{ line|mdsafe }}**{% endif %}{% endwith %} 스페이스 시작
{%- with line = title|displayline %}{% if line %}
{{ line|truncate(64)|mdsafe }}
{%- endif %}{% endwith %}
{%- if url %}
{{ url }}
{%- endif %}$tpl$)
        ) AS source(template_key, channel_id, format_variant, go_sha256, body)
    LOOP
        SELECT t.id, pg_catalog.encode(pg_catalog.sha256(pg_catalog.convert_to(t.body, 'UTF8')), 'hex') AS sha256
        INTO target
        FROM public.notification_templates t
        WHERE t.template_key = item.template_key
          AND t.format_variant = item.format_variant
          AND t.channel_id IS NOT DISTINCT FROM item.channel_id;
        IF NOT FOUND THEN
            RAISE EXCEPTION 'notification template %/%/% is missing',
                item.template_key, item.format_variant, item.channel_id;
        END IF;
        IF target.sha256 <> item.go_sha256 THEN
            RAISE EXCEPTION 'notification template %/%/% body sha256 % is not the released Go template %',
                item.template_key, item.format_variant, item.channel_id, target.sha256, item.go_sha256;
        END IF;
        UPDATE public.notification_templates SET body = item.body WHERE id = target.id;
        converted := converted + 1;
    END LOOP;
    IF (SELECT count(*) FROM public.notification_templates) <> converted THEN
        RAISE EXCEPTION 'notification_templates has % rows without a minijinja conversion',
            (SELECT count(*) FROM public.notification_templates) - converted;
    END IF;
END
$convert$;

COMMIT;
