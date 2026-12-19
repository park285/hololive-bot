use hololive_collector_core::collection::{EnvelopeSpec, envelope};
use hololive_model::contracts::sourceobservation::{
    CommunityPageCoverageV1, CommunityPayloadV1, CommunityPostV1, Completeness, Continuity,
    Envelope, LeaseProof, ObservationKind as Kind, Provider,
};

#[derive(Default)]
pub struct Page<'a> {
    pub post: Option<&'a str>,
    pub max_results: Option<i64>,
}

pub fn community_page(
    lease: &LeaseProof,
    subject: &str,
    generation: i64,
    page: &Page<'_>,
) -> Envelope {
    let spec = EnvelopeSpec {
        provider: Provider::YouTubeJs,
        kind: Kind::CommunityPage,
        subject,
        generation,
        lease,
        completeness: Completeness::Complete,
        continuity: Continuity::Contiguous,
    };
    let payload = CommunityPayloadV1 {
        channel_id: subject.to_owned(),
        posts: page
            .post
            .map(|post_id| CommunityPostV1 {
                post_id: post_id.to_owned(),
                channel_id: subject.to_owned(),
                ..CommunityPostV1::default()
            })
            .into_iter()
            .collect(),
        coverage: CommunityPageCoverageV1 {
            channel_id: subject.to_owned(),
            max_results: page.max_results.unwrap_or(10),
            page_count: 1,
            cursor_end: String::new(),
            exhausted: true,
        },
    };
    envelope(&spec, &payload).expect("envelope")
}
