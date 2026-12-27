local key = KEYS[1]
local charge_ms = tonumber(ARGV[1])
local window_ms = tonumber(ARGV[2])
local limit = tonumber(ARGV[3])
local member = ARGV[4]
local ttl_sec = tonumber(ARGV[5])

local reconcile = tonumber(ARGV[6])
local now_ms = reconcile or charge_ms
local cutoff = now_ms - window_ms
local count
local oldest
if reconcile then
  local minimum = '(' .. cutoff
  count = redis.call('ZCOUNT', key, minimum, '+inf')
  local candidates = redis.call('ZRANGEBYSCORE', key, charge_ms, charge_ms, 'LIMIT', 0, limit)
  for _, candidate in ipairs(candidates) do
    if candidate == member then
      return {1, count, 0}
    end
  end
  if count < limit then
    return redis.error_reply('ERR unresolved sliding window decision')
  end
  oldest = redis.call('ZRANGEBYSCORE', key, minimum, '+inf', 'WITHSCORES', 'LIMIT', 0, 1)
else
  redis.call('ZREMRANGEBYSCORE', key, '-inf', cutoff)
  count = redis.call('ZCARD', key)
end
if count >= limit then
  local retry_after_ms = 0
  oldest = oldest or redis.call('ZRANGE', key, 0, 0, 'WITHSCORES')
  if oldest[2] ~= nil then
    local oldest_ms = tonumber(oldest[2])
    retry_after_ms = window_ms - (now_ms - oldest_ms)
    if retry_after_ms < 0 then
      retry_after_ms = 0
    end
  end
  return {0, count, retry_after_ms}
end

local added = redis.call('ZADD', key, 'NX', now_ms, member)
if added == 1 then
  redis.call('EXPIRE', key, ttl_sec)
else
  redis.call('EXPIRE', key, ttl_sec, 'NX')
end
return {1, count + added, 0}
