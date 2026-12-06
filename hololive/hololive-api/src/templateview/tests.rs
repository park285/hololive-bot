use super::*;

fn padding() -> String {
    ZERO_WIDTH_SPACE.repeat(KAKAO_SEE_MORE_PADDING)
}

#[test]
fn folds_after_first_line_and_is_idempotent() {
    let long_rest = "가".repeat(300);
    let multi = format!("헤더 라인\n{long_rest}");
    let folded = fold_for_see_more(&multi);
    assert_eq!(folded, format!("헤더 라인{}\n{long_rest}", padding()));
    assert_eq!(fold_for_see_more(&folded), folded);
    assert_ne!(fold_for_see_more("짧은 메시지\n본문"), "짧은 메시지\n본문");
}

#[test]
fn leaves_single_line_and_blank_rest_untouched() {
    let single = "a".repeat(300);
    assert_eq!(fold_for_see_more(&single), single);
    let blank_rest = format!("{}\n   ", "가".repeat(300));
    assert_eq!(fold_for_see_more(&blank_rest), blank_rest);
}

#[test]
fn keeps_head_paragraph_up_to_four_lines() {
    let body = format!("1 · 채널\n{}", "긴 제목 ".repeat(60));
    for (head, sep) in [
        ("🔔 설정된 알람 · 16개", "\n\n"),
        ("📅 채널 일정\n7일 이내 · 5개", "\n\n"),
        (
            "방송 이력 3건\n멤버: 미코\n타입: 노래\n일부 결과만 표시했습니다.",
            "\n\n",
        ),
        ("📅 예정 방송 · 3개\n24시간 이내", "\n  \n"),
    ] {
        let text = format!("{head}{sep}{body}");
        let got = fold_for_see_more(&text);
        assert_eq!(got, format!("{head}{}{sep}{body}", padding()), "{head}");
        assert_eq!(got.replace(ZERO_WIDTH_SPACE, ""), text);
    }
}

#[test]
fn falls_back_to_first_line_when_head_is_too_long() {
    let head = "1\n2\n3\n4\n5";
    let text = format!("{head}\n\nbody");
    assert_eq!(
        fold_for_see_more(&text),
        format!("1{}\n2\n3\n4\n5\n\nbody", padding())
    );
}

#[test]
fn fold_threshold_is_two_items() {
    assert!(!should_fold_items(1));
    assert!(should_fold_items(2));
}
