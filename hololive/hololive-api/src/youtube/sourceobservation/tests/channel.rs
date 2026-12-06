use std::time::Duration;

use hololive_shared::contracts::sourceobservation::{
    ChannelPhotoCoverageV1, ChannelPhotoV1, ChannelProfileCoverageV1, ChannelProfileV1,
    Completeness, Continuity, Envelope, FieldValue, LeaseProof, ObservationKind, PhotoVariantV1,
    Provider, marshal_payload_v1,
};

use super::super::{ChannelPolicy, Consumer, ContractVersion, SupportedContracts};
use super::support::{CHANNEL, Fixture, Spec, envelope};

const HOUR: Duration = Duration::from_hours(1);

fn present(value: &str) -> FieldValue<String> {
    FieldValue {
        present: true,
        value: value.to_owned(),
    }
}

fn channel_envelope(proof: &LeaseProof, kind: ObservationKind, payload: String) -> Envelope {
    let spec = Spec {
        provider: Provider::YouTubeJs,
        kind,
        subject: CHANNEL,
        completeness: Completeness::Complete,
        continuity: Continuity::Contiguous,
    };
    envelope(&spec, proof, payload, 1)
}

fn profile(
    proof: &LeaseProof,
    description: FieldValue<String>,
    joined_date: FieldValue<String>,
) -> Envelope {
    let fields = [
        ("description", description.present),
        ("joined_date", joined_date.present),
    ]
    .into_iter()
    .filter(|&(_, present)| present)
    .map(|(name, _)| name.to_owned())
    .collect();
    let payload = marshal_payload_v1(&ChannelProfileV1 {
        channel_id: CHANNEL.to_owned(),
        description,
        joined_date,
        coverage: ChannelProfileCoverageV1 {
            channel_id: CHANNEL.to_owned(),
            fields,
        },
        ..ChannelProfileV1::default()
    })
    .expect("profile payload");
    channel_envelope(proof, ObservationKind::ChannelProfile, payload)
}

fn photo(proof: &LeaseProof, url: &str, size: i64, media: &str) -> Envelope {
    let payload = marshal_payload_v1(&ChannelPhotoV1 {
        channel_id: CHANNEL.to_owned(),
        variants: vec![PhotoVariantV1 {
            kind: "avatar".to_owned(),
            url: url.to_owned(),
            width: size,
            height: size,
            stable_media_id: media.to_owned(),
            content_fingerprint: String::new(),
        }],
        coverage: ChannelPhotoCoverageV1 {
            channel_id: CHANNEL.to_owned(),
            variants: vec!["avatar".to_owned()],
        },
    })
    .expect("photo payload");
    channel_envelope(proof, ObservationKind::ChannelPhoto, payload)
}

struct Channel {
    fixture: Fixture,
    consumer: Consumer,
    proof: LeaseProof,
}

impl Channel {
    async fn new(kind: ObservationKind, policy: ChannelPolicy) -> Self {
        let fixture = Fixture::new().await;
        let consumer = fixture.consumer().with_channel_policy(policy);
        let proof = fixture
            .seed_lease(
                (Provider::YouTubeJs, kind),
                CHANNEL,
                "youtubejs_channel_metadata",
            )
            .await;
        Self {
            fixture,
            consumer,
            proof,
        }
    }

    async fn consume(&mut self, build: impl FnOnce(&LeaseProof) -> Envelope) {
        let envelope = build(&self.proof);
        self.fixture.consume(&self.consumer, &envelope).await;
        self.proof = self.fixture.advance_lease(&self.proof, HOUR).await;
    }
}

#[tokio::test]
async fn profile_absent_field_does_not_clear_description() {
    let mut channel = Channel::new(ObservationKind::ChannelProfile, ChannelPolicy::default()).await;
    channel
        .consume(|proof| profile(proof, present("hello"), FieldValue::default()))
        .await;
    channel
        .consume(|proof| profile(proof, FieldValue::default(), present("2019-01-02")))
        .await;
    let kept: bool = channel
        .fixture
        .scalar(
            "SELECT description_set AND description = 'hello' AND joined_date = '2019-01-02'
             FROM youtube_channel_profile_heads WHERE channel_id = 'UC_TEST'",
            &[],
        )
        .await;
    assert!(kept);
}

#[tokio::test]
async fn profile_joined_date_conflict_keeps_existing_and_records_conflict() {
    let mut channel = Channel::new(ObservationKind::ChannelProfile, ChannelPolicy::default()).await;
    channel
        .consume(|proof| profile(proof, FieldValue::default(), present("2019-01-02")))
        .await;
    channel
        .consume(|proof| profile(proof, FieldValue::default(), present("2020-03-04")))
        .await;
    let joined: String = channel
        .fixture
        .scalar(
            "SELECT joined_date FROM youtube_channel_profile_heads WHERE channel_id = 'UC_TEST'",
            &[],
        )
        .await;
    assert_eq!(joined, "2019-01-02");
    let conflict: String = channel
        .fixture
        .scalar(
            "SELECT entity_kind || ':' || entity_key || ':' || field_name FROM source_reconciliation_conflicts",
            &[],
        )
        .await;
    assert_eq!(conflict, "youtube_channel_profile:UC_TEST:joined_date");
}

#[tokio::test]
async fn photo_same_identity_new_url_writes_no_change() {
    let policy = ChannelPolicy {
        photo_change_min_observations: 2,
        photo_change_stability: Duration::from_nanos(1),
        ..ChannelPolicy::default()
    };
    let mut channel = Channel::new(ObservationKind::ChannelPhoto, policy).await;
    let first = |proof: &LeaseProof| photo(proof, "https://img.test/a.jpg?s=88", 88, "media-1");
    channel.consume(first).await;
    channel.consume(first).await;
    channel
        .consume(|proof| photo(proof, "https://img.test/a.jpg?s=800", 800, "media-1"))
        .await;
    assert_eq!(channel.fixture.count("youtube_channel_profiles").await, 1);
    let avatar: String = channel
        .fixture
        .scalar(
            "SELECT avatar::text FROM youtube_channel_profiles WHERE channel_id = 'UC_TEST'",
            &[],
        )
        .await;
    assert!(avatar.contains("s=88"), "{avatar}");
    assert!(!avatar.contains("s=800"), "{avatar}");
}

#[tokio::test]
async fn photo_different_identity_requires_stability_and_keeps_variants() {
    let mut channel = Channel::new(ObservationKind::ChannelPhoto, ChannelPolicy::default()).await;
    channel
        .consume(|proof| photo(proof, "https://img.test/a.jpg", 88, "media-1"))
        .await;
    channel
        .consume(|proof| photo(proof, "https://img.test/b.jpg", 88, "media-2"))
        .await;
    assert_eq!(channel.fixture.count("youtube_channel_profiles").await, 0);
    assert_eq!(
        channel
            .fixture
            .count("youtube_channel_photo_variants")
            .await,
        2
    );
    let fingerprint: String = channel
        .fixture
        .scalar(
            "SELECT content_fingerprint FROM youtube_channel_photo_variants ORDER BY scheduled_for LIMIT 1",
            &[],
        )
        .await;
    assert_eq!(fingerprint, "");
}

#[tokio::test]
async fn profile_fields_round_trip_through_evidence_and_head_in_column_order() {
    let mut channel = Channel::new(ObservationKind::ChannelProfile, ChannelPolicy::default()).await;
    channel
        .consume(|proof| {
            let payload = marshal_payload_v1(&ChannelProfileV1 {
                channel_id: CHANNEL.to_owned(),
                handle: present("@handle"),
                description: present("about"),
                country: present("JP"),
                joined_date: present("2019-01-02"),
                coverage: ChannelProfileCoverageV1 {
                    channel_id: CHANNEL.to_owned(),
                    fields: ["handle", "description", "country", "joined_date"]
                        .map(str::to_owned)
                        .to_vec(),
                },
            })
            .expect("profile payload");
            channel_envelope(proof, ObservationKind::ChannelProfile, payload)
        })
        .await;
    let evidence: String = channel
        .fixture
        .scalar(
            "SELECT concat_ws('|', handle_present, handle, description_present, description,
                              country_present, country, joined_date_present, joined_date, complete)
             FROM youtube_channel_profile_evidence WHERE channel_id = 'UC_TEST'",
            &[],
        )
        .await;
    assert_eq!(evidence, "t|@handle|t|about|t|JP|t|2019-01-02|t");
    let head: String = channel
        .fixture
        .scalar(
            "SELECT concat_ws('|', handle_set, handle, description_set, description,
                              country_set, country, joined_date_set, joined_date)
             FROM youtube_channel_profile_heads WHERE channel_id = 'UC_TEST'",
            &[],
        )
        .await;
    assert_eq!(head, "t|@handle|t|about|t|JP|t|2019-01-02");
}

#[tokio::test]
async fn profile_explicit_empty_does_not_clear_without_stability() {
    let mut channel = Channel::new(ObservationKind::ChannelProfile, ChannelPolicy::default()).await;
    channel
        .consume(|proof| profile(proof, present("hello"), FieldValue::default()))
        .await;
    channel
        .consume(|proof| profile(proof, present(""), FieldValue::default()))
        .await;
    let description: String = channel
        .fixture
        .scalar(
            "SELECT description FROM youtube_channel_profile_heads WHERE channel_id = 'UC_TEST'",
            &[],
        )
        .await;
    assert_eq!(description, "hello");
}

#[tokio::test]
async fn photo_without_identity_cannot_change_canonical() {
    let policy = ChannelPolicy {
        photo_change_min_observations: 2,
        photo_change_stability: Duration::from_nanos(1),
        ..ChannelPolicy::default()
    };
    let mut channel = Channel::new(ObservationKind::ChannelPhoto, policy).await;
    channel
        .consume(|proof| photo(proof, "https://img.test/a.jpg?s=88", 88, ""))
        .await;
    let counts = (
        channel
            .fixture
            .count("youtube_channel_photo_variants")
            .await,
        channel.fixture.count("youtube_channel_profiles").await,
    );
    assert_eq!(counts, (1, 0));
}

#[test]
fn channel_metadata_supported_providers() {
    let supported = SupportedContracts::initial();
    let cases = [
        (Provider::Holodex, ObservationKind::ChannelProfile, false),
        (Provider::Holodex, ObservationKind::ChannelPhoto, true),
        (Provider::YouTubeJs, ObservationKind::ChannelProfile, true),
        (Provider::YouTubeJs, ObservationKind::ChannelPhoto, true),
    ];
    for (provider, kind, want) in cases {
        let version = ContractVersion {
            provider,
            kind,
            schema: 1,
            generation: 1,
        };
        assert_eq!(supported.supports(&version), want, "{provider:?}/{kind:?}");
    }
}
