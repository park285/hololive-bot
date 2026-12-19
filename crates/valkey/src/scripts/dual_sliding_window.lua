local now_ms = tonumber(ARGV[1])
local window_ms = tonumber(ARGV[2])
local member = ARGV[5]
local ttl_sec = tonumber(ARGV[6])
local cutoff_ms = now_ms - window_ms
local active_min = '(' .. cutoff_ms

for index, key in ipairs(KEYS) do
  local limit = tonumber(ARGV[index + 2])
  local count = redis.call('ZCOUNT', key, active_min, '+inf')
  if count >= limit then
    local retry_after_ms = 0
    local oldest = redis.call('ZRANGEBYSCORE', key, active_min, '+inf', 'WITHSCORES', 'LIMIT', 0, 1)
    if oldest[2] ~= nil then
      retry_after_ms = window_ms - (now_ms - tonumber(oldest[2]))
      if retry_after_ms < 0 then
        retry_after_ms = 0
      end
    end
    return {0, retry_after_ms}
  end
end

for _, key in ipairs(KEYS) do
  redis.call('ZREMRANGEBYSCORE', key, '-inf', cutoff_ms)
  redis.call('ZADD', key, now_ms, member)
  redis.call('EXPIRE', key, ttl_sec)
end
return {1, 0}
