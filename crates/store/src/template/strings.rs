pub(super) const KEYS: &[&str] = &[
    "alarmtype/ALL",
    "alarmtype/ANNIVERSARY",
    "alarmtype/BIRTHDAY",
    "alarmtype/COMMUNITY",
    "alarmtype/LIVE",
    "alarmtype/SHORTS",
    "calendar/badge_anniversary",
    "calendar/badge_birthday",
    "calendar/day",
    "calendar/empty",
    "calendar/header_month",
    "calendar/overflow_footer",
    "calendar/summary",
    "calendar/unknown",
    "error/alarm_add_failed",
    "error/alarm_clear_failed",
    "error/alarm_list_failed",
    "error/alarm_need_member_name_add",
    "error/alarm_need_member_name_remove",
    "error/alarm_remove_failed",
    "error/alarm_service_not_initialized",
    "error/broadcast_history_query_failed",
    "error/broadcast_thumbnail_download_failed",
    "error/broadcast_thumbnail_not_found",
    "error/broadcast_thumbnail_usage",
    "error/broadcast_time_query_failed",
    "error/broadcast_type_unknown",
    "error/calendar_query_failed",
    "error/cannot_display_member_info",
    "error/command_processing_failed",
    "error/command_rate_limited",
    "error/graduated_member_blocked",
    "error/invalid_alarm_usage",
    "error/iris_connection_failed",
    "error/live_stream_query_failed",
    "error/member_profile_build_failed",
    "error/member_profile_load_failed",
    "error/no_member_info_found",
    "error/schedule_need_member_name",
    "error/schedule_poster_need_member_name",
    "error/schedule_poster_query_failed",
    "error/schedule_query_failed",
    "error/unknown_command",
    "error/upcoming_stream_query_failed",
    "karing/alarm_title_live",
    "karing/alarm_title_live_premiere",
    "karing/alarm_title_prelive",
    "karing/alarm_title_prelive_premiere",
    "karing/count_suffix",
    "karing/item_title_community_fallback",
    "karing/outbox_time_community",
    "karing/outbox_time_live",
    "karing/outbox_time_shorts",
    "karing/outbox_time_video",
    "karing/outbox_time_video_premiere",
    "karing/outbox_title_community",
    "karing/outbox_title_live",
    "karing/outbox_title_shorts",
    "karing/outbox_title_video",
    "karing/outbox_title_video_premiere",
    "karing/status_community",
    "karing/status_fallback",
    "karing/status_shorts",
    "karing/status_video",
    "karing/status_video_premiere",
    "karing/time_fallback",
    "karing/time_left_live",
    "karing/time_left_prelive",
    "karing/title_fallback",
    "livecard/badge_chzzk",
    "livecard/header",
    "livecard/overflow_footer",
    "livecard/summary",
    "misc/alarm_no_stream",
    "misc/alarm_no_title",
    "misc/chzzk_title",
    "misc/schedule_poster_not_found",
    "misc/time_unknown",
    "misc/vtuber_fallback",
    "notify/graduated_member_warning",
    "org/Hololive",
    "org/Independents",
    "org/Nijisanji",
    "org/Stellive",
    "profilecard/badge_graduated",
    "rankcard/header",
    "rankcard/summary",
    "rankcard/total",
    "social/オフィシャルグッズ",
    "social/公式グッズ",
    "social/歌の再生リスト",
    "timefmt/relative_days",
    "timefmt/relative_hours_minutes",
    "timefmt/relative_minutes",
    "timefmt/stream_time_days",
    "timefmt/stream_time_hours_minutes",
    "timefmt/stream_time_minutes",
];

fn signature(name: &str) -> &'static str {
    match name {
        "calendar/day" | "calendar/header_month" | "timefmt/relative_hours_minutes" => "dd",
        "calendar/summary" => "ddd",
        "timefmt/stream_time_days"
        | "timefmt/stream_time_minutes"
        | "karing/count_suffix"
        | "rankcard/summary" => "sd",
        "timefmt/stream_time_hours_minutes" => "sdd",
        "rankcard/total" => "s",
        "calendar/badge_anniversary"
        | "calendar/overflow_footer"
        | "timefmt/relative_days"
        | "timefmt/relative_minutes"
        | "karing/alarm_title_prelive"
        | "karing/alarm_title_prelive_premiere"
        | "karing/time_left_prelive"
        | "karing/outbox_title_video_premiere"
        | "karing/outbox_time_video_premiere"
        | "livecard/summary"
        | "livecard/overflow_footer" => "d",
        _ => "",
    }
}

pub(super) fn valid_arguments(name: &str, body: &str) -> bool {
    let mut expected = signature(name).chars();
    let mut chars = body.chars();
    while let Some(ch) = chars.next() {
        if ch == '%'
            && let Some(kind @ ('s' | 'd')) = chars.next()
            && expected.next() != Some(kind)
        {
            return false;
        }
    }
    expected.next().is_none()
}
