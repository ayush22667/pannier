use fred::interfaces::LuaInterface;

use super::{RedisHandle, RedisResultExt};
use crate::{errors::AppResult, settings::Bucket, types::RiderId};

/// Drops riders not seen since the cutoff from both presence structures. Atomic, so any
/// number of sweepers may run, and a ping racing the sweep just adds the rider back.
const SWEEP: &str = r"
local ids = redis.call('ZRANGEBYSCORE', KEYS[1], '-inf', '(' .. ARGV[1], 'LIMIT', 0, 500)
if #ids > 0 then
  redis.call('ZREM', KEYS[1], unpack(ids))
  redis.call('ZREM', KEYS[2], unpack(ids))
end
return ids
";

/// Token bucket. Uses the Redis clock so that API instances need not agree on the time.
const TAKE_TOKEN: &str = r"
local burst, per_sec = tonumber(ARGV[1]), tonumber(ARGV[2])
local clock = redis.call('TIME')
local now = tonumber(clock[1]) * 1000 + math.floor(tonumber(clock[2]) / 1000)
local saved = redis.call('HMGET', KEYS[1], 't', 'ts')
local tokens, ts = tonumber(saved[1]) or burst, tonumber(saved[2]) or now
tokens = math.min(burst, tokens + math.max(0, now - ts) / 1000 * per_sec)
local allowed, retry_ms = 0, 0
if tokens >= 1 then
  allowed, tokens = 1, tokens - 1
else
  retry_ms = math.ceil((1 - tokens) / per_sec * 1000)
end
redis.call('HSET', KEYS[1], 't', tostring(tokens), 'ts', tostring(now))
redis.call('PEXPIRE', KEYS[1], math.ceil(burst / per_sec * 1000) + 1000)
return {allowed, math.floor(tokens), retry_ms}
";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BucketDecision {
    pub allowed: bool,
    pub remaining: u64,
    pub retry_after_ms: u64,
}

impl RedisHandle {
    /// Removes riders last seen before `cutoff_ms` and returns them.
    pub async fn sweep_offline(&self, cutoff_ms: i64) -> AppResult<Vec<RiderId>> {
        let ids: Vec<String> = self
            .pool
            .eval(
                SWEEP,
                vec![self.last_seen_key(), self.positions_key()],
                cutoff_ms,
            )
            .await
            .redis()?;
        Ok(ids.iter().filter_map(|id| id.parse().ok()).collect())
    }

    pub async fn take_token(
        &self,
        class: &str,
        principal: &str,
        bucket: Bucket,
    ) -> AppResult<BucketDecision> {
        let (allowed, remaining, retry_after_ms): (u64, u64, u64) = self
            .pool
            .eval(
                TAKE_TOKEN,
                self.bucket_key(class, principal),
                vec![bucket.burst.to_string(), bucket.per_sec.to_string()],
            )
            .await
            .redis()?;
        Ok(BucketDecision {
            allowed: allowed == 1,
            remaining,
            retry_after_ms,
        })
    }
}
