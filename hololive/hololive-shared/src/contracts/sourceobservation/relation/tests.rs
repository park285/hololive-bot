use serde::Deserialize;

use super::{AbsenceCapability, CoverageRelation};
use crate::contracts::sourceobservation::{
    ChannelListCoverageV1, ObservationKind, ShortsListCoverageV1, VideoListItemV1,
};

const GOLDEN: &str = include_str!("testdata/go.jsonl");

#[derive(Deserialize)]
struct Tables {
    channels: Vec<ChannelListCoverageV1>,
    videos: Vec<VideoListItemV1>,
    shorts: Vec<ShortsListCoverageV1>,
}

#[derive(Deserialize)]
struct Relations {
    channel: Vec<Vec<u8>>,
    channel_video: Vec<Vec<bool>>,
    shorts: Vec<Vec<u8>>,
}

const fn code(relation: CoverageRelation) -> u8 {
    match relation {
        CoverageRelation::Disjoint => 0,
        CoverageRelation::Equal => 1,
        CoverageRelation::Covers => 2,
        CoverageRelation::CoveredBy => 3,
    }
}

fn golden() -> (Tables, Relations) {
    let mut lines = GOLDEN.lines();
    let tables = serde_json::from_str(lines.next().expect("tables row")).expect("tables");
    let relations = serde_json::from_str(lines.next().expect("relations row")).expect("relations");
    (tables, relations)
}

#[test]
fn channel_list_relations_match_go() {
    let (tables, relations) = golden();
    let got: Vec<Vec<u8>> = tables
        .channels
        .iter()
        .map(|candidate| {
            tables
                .channels
                .iter()
                .map(|evidence| code(candidate.relate(evidence)))
                .collect()
        })
        .collect();
    assert_eq!(got, relations.channel);
    let covers: Vec<Vec<bool>> = tables
        .channels
        .iter()
        .map(|coverage| {
            tables
                .videos
                .iter()
                .map(|video| coverage.covers_video(video))
                .collect()
        })
        .collect();
    assert_eq!(covers, relations.channel_video);
}

#[test]
fn shorts_list_relations_match_go() {
    let (tables, relations) = golden();
    let got: Vec<Vec<u8>> = tables
        .shorts
        .iter()
        .map(|candidate| {
            tables
                .shorts
                .iter()
                .map(|evidence| code(candidate.relate(evidence)))
                .collect()
        })
        .collect();
    assert_eq!(got, relations.shorts);
    let video = &tables.videos[0];
    assert!(
        tables
            .shorts
            .iter()
            .all(|coverage| coverage.covers_video(video)
                == (coverage.channel_id == video.channel_id))
    );
}

#[test]
fn only_list_and_live_kinds_prove_scoped_absence() {
    let scoped = [
        ObservationKind::VideoList,
        ObservationKind::ShortsList,
        ObservationKind::LiveSnapshot,
    ];
    let positive = [
        ObservationKind::CommunityPage,
        ObservationKind::ChannelProfile,
        ObservationKind::ChannelPhoto,
        ObservationKind::Schedule,
        ObservationKind::ChannelLiveCheck,
        ObservationKind::VideoLiveCheck,
    ];
    assert!(
        scoped
            .iter()
            .all(|kind| kind.absence_capability() == AbsenceCapability::Scoped)
    );
    assert!(
        positive
            .iter()
            .all(|kind| kind.absence_capability() == AbsenceCapability::PositiveOnly)
    );
    assert_eq!(AbsenceCapability::Scoped.as_str(), "SCOPED_ABSENCE");
    let allowing: Vec<_> = [
        CoverageRelation::Disjoint,
        CoverageRelation::Equal,
        CoverageRelation::Covers,
        CoverageRelation::CoveredBy,
    ]
    .into_iter()
    .filter(|relation| relation.allows_absence())
    .collect();
    assert_eq!(
        allowing,
        [CoverageRelation::Equal, CoverageRelation::Covers]
    );
}
