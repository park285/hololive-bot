use super::{Author, Post, Quote};

const WIRE: &str = r#"{"id":"2138334435066216543","author":{"id":"2054825907916054528","name":"member"},"posted_at":"2026-12-30T18:00:32Z","text":"schedule https://youtu.be/mTIw7kwjxWQ","reply":false,"photos":["https://pbs.twimg.com/media/a.jpg?name=orig"],"quote":{"author":{"id":"7","name":"other"},"posted_at":"2026-12-29T03:00:00Z","text":"quoted"}}"#;

fn post() -> Post {
    Post {
        id: "2138334435066216543".to_owned(),
        author: Author {
            id: "2054825907916054528".to_owned(),
            name: "member".to_owned(),
        },
        posted_at: "2026-12-30T18:00:32Z".parse().expect("posted_at"),
        text: "schedule https://youtu.be/mTIw7kwjxWQ".to_owned(),
        reply: false,
        photos: vec!["https://pbs.twimg.com/media/a.jpg?name=orig".to_owned()],
        quote: Some(Quote {
            author: Author {
                id: "7".to_owned(),
                name: "other".to_owned(),
            },
            posted_at: "2026-12-29T03:00:00Z".parse().expect("quoted posted_at"),
            text: "quoted".to_owned(),
        }),
    }
}

#[test]
fn posts_keep_their_wire_names() {
    assert_eq!(serde_json::to_string(&post()).expect("encode"), WIRE);
    assert_eq!(serde_json::from_str::<Post>(WIRE).expect("decode"), post());
}

#[test]
fn posts_reject_fields_outside_the_contract() {
    let extended = WIRE.replacen("{\"id\"", "{\"lang\":\"ja\",\"id\"", 1);
    assert!(serde_json::from_str::<Post>(&extended).is_err());
    let unquoted = WIRE.replace(",\"quote\":{\"author\":{\"id\":\"7\",\"name\":\"other\"},\"posted_at\":\"2026-12-29T03:00:00Z\",\"text\":\"quoted\"}", ",\"quote\":null");
    assert_eq!(
        serde_json::from_str::<Post>(&unquoted)
            .expect("unquoted")
            .quote,
        None
    );
}
