use super::{Host, subscription_host, supports_hosts};

const UNIT_B: &str = "UC3OH5FKQ3qtl4uRme_vZTgA";
const ACHRORA: &str = "UChpRPsAeSZn5DistGacR3iA";

#[test]
fn only_unit_b_members_on_the_unit_b_channel_are_subscription_hosts() {
    assert!(supports_hosts(UNIT_B));
    assert!(!supports_hosts(ACHRORA));
    assert_eq!(
        subscription_host(UNIT_B, "kiyosumi-lyra"),
        Some(Host {
            id: "kiyosumi-lyra",
            display_name: "라이라[유닛b]".to_owned(),
        })
    );
    for (channel, host) in [
        (UNIT_B, "rumigaki-rirara"),
        (ACHRORA, "rumigaki-rirara"),
        (ACHRORA, "kiyosumi-lyra"),
        (UNIT_B, ""),
    ] {
        assert_eq!(subscription_host(channel, host), None, "{channel} {host}");
    }
}
