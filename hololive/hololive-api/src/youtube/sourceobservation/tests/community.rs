use hololive_shared::contracts::sourceobservation::ObservationKind;

use super::support::{
    CHANNEL, Fixture, claim_options, community_envelope, community_lease, deadline,
};

#[tokio::test]
async fn community_claim_finalizes_canonical_posts_applications_and_offset() {
    let fixture = Fixture::new().await;
    let proof = community_lease(&fixture).await;
    let id = fixture
        .publish(&community_envelope(&proof, &["post-1", "post-2"]))
        .await;
    let consumer = fixture.consumer();
    let batch = consumer
        .repository()
        .claim_batch(
            &claim_options(&[ObservationKind::CommunityPage]),
            deadline(),
        )
        .await
        .expect("claim");
    consumer
        .consume_claim(&batch.claims[0].claim(&batch.consumer_name), deadline())
        .await
        .expect("consume");
    let status: String = fixture
        .scalar(
            "SELECT status FROM source_observation_queue WHERE observation_id = $1",
            &[&id],
        )
        .await;
    assert_eq!(status, "PROCESSED");
    assert_eq!(fixture.count("youtube_community_posts").await, 2);
    assert_eq!(
        fixture.applications().await,
        [
            "community_post:community:post-1:APPLIED".to_owned(),
            "community_post:community:post-2:APPLIED".to_owned(),
            format!("community_subject_head:{CHANNEL}:APPLIED"),
            format!("community_window:{CHANNEL}:CANONICALIZED"),
        ]
    );
    let offset: i64 = fixture
        .scalar(
            "SELECT last_processed_id FROM source_observation_consumer_offsets
             WHERE consumer_name = 'youtube-community-processor' AND observation_kind = 'community_page'",
            &[],
        )
        .await;
    assert_eq!(offset, id);
}
