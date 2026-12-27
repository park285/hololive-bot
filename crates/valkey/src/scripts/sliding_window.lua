local key = KEYS[1]
local now_ms = tonumber(ARGV[1])
local window_ms = tonumber(ARGV[2])
local limit = tonumber(ARGV[3])
local member = ARGV[4]
local ttl_sec = tonumber(ARGV[5])

local reconcile = ARGV[6] == '1'
if not reconcile then
  redis.call('ZREMRANGEBYSCORE', key, '-inf', now_ms - window_ms)
end
local count = redis.call('ZCARD', key)
if reconcile then
  local candidates = redis.call('ZRANGEBYSCORE', key, now_ms, now_ms, 'LIMIT', 0, limit)
  for _, candidate in ipairs(candidates) do
    if candidate == member then
      return {1, count, 0}
    end
  end
  if count < limit then
    return redis.error_reply('ERR unresolved sliding window decision')
  end
end
if count >= limit then
  local retry_after_ms = 0
  local oldest = redis.call('ZRANGE', key, 0, 0, 'WITHSCORES')
  if oldest[2] ~= nil then
    local oldest_ms = tonumber(oldest[2])
    retry_after_ms = window_ms - (now_ms - oldest_ms)
    if reconcile and retry_after_ms <= 0 then
      return redis.error_reply('ERR unresolved sliding window decision')
    end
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
