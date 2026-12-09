local value = redis.call('GET', KEYS[1])
if not value then
  return 0
end
if string.sub(value, 1, string.len(ARGV[1])) ~= ARGV[1] then
  return -1
end
redis.call('EXPIRE', KEYS[1], ARGV[2])
return 1
