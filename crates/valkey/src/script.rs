use std::sync::OnceLock;

use redis::aio::ConnectionManager;

pub struct CachedScript {
    source: &'static str,
    sha1: OnceLock<String>,
}

impl CachedScript {
    pub(crate) const fn new(source: &'static str) -> Self {
        Self {
            source,
            sha1: OnceLock::new(),
        }
    }

    fn sha1(&self) -> &str {
        self.sha1.get_or_init(|| {
            let digest = aws_lc_rs::digest::digest(
                &aws_lc_rs::digest::SHA1_FOR_LEGACY_USE_ONLY,
                self.source.as_bytes(),
            );
            hololive_shared::hex::hex(digest.as_ref())
        })
    }

    pub(crate) async fn invoke<T: redis::FromRedisValue>(
        &self,
        connection: &mut ConnectionManager,
        keys: &[&str],
        configure: impl Fn(&mut redis::Cmd),
    ) -> redis::RedisResult<T> {
        let mut evalsha = redis::cmd("EVALSHA");
        evalsha.arg(self.sha1()).arg(keys.len()).arg(keys);
        configure(&mut evalsha);
        match evalsha.query_async(connection).await {
            Err(error)
                if error.kind() == redis::ErrorKind::Server(redis::ServerErrorKind::NoScript) =>
            {
                let mut eval = redis::cmd("EVAL");
                eval.arg(self.source).arg(keys.len()).arg(keys);
                configure(&mut eval);
                eval.query_async(connection).await
            }
            outcome => outcome,
        }
    }
}
