local current = tonumber(redis.call('GET', KEYS[1]) or '') or 0
local candidate = tonumber(ARGV[1])
if candidate <= current then
  return 0
end
redis.call('SET', KEYS[1], ARGV[1], 'PX', ARGV[2])
return 1
