package emoticon

import (
	"slices"
	"strings"
	"sync"
	"time"
)

const (
	DefaultUserRateLimit  = 2
	DefaultUserRateWindow = time.Minute
	maxRateTrackedUsers   = 4096
)

type UserRateLimiter struct {
	limit  int
	window time.Duration
	now    func() time.Time

	mu      sync.Mutex
	history map[string][]time.Time
}

func NewUserRateLimiter(limit int, window time.Duration) *UserRateLimiter {
	if limit <= 0 {
		limit = DefaultUserRateLimit
	}

	if window <= 0 {
		window = DefaultUserRateWindow
	}

	return &UserRateLimiter{
		limit:   limit,
		window:  window,
		now:     time.Now,
		history: make(map[string][]time.Time),
	}
}

func (l *UserRateLimiter) Allow(room, userID string) (bool, time.Duration) {
	if l == nil {
		return true, 0
	}

	key := rateLimitSubjectKey(room, userID)

	nowFn := l.now
	if nowFn == nil {
		nowFn = time.Now
	}

	now := nowFn()
	cutoff := now.Add(-l.window)

	l.mu.Lock()
	defer l.mu.Unlock()

	if l.history == nil {
		l.history = make(map[string][]time.Time)
	}

	entries := pruneExpired(l.history[key], cutoff)
	if len(entries) >= l.limit {
		l.history[key] = entries

		retryAfter := max(time.Duration(0), entries[0].Add(l.window).Sub(now))

		return false, retryAfter
	}

	if _, exists := l.history[key]; !exists && len(l.history) >= maxRateTrackedUsers {
		l.sweepLocked(cutoff)
	}

	l.history[key] = append(entries, now)

	return true, 0
}

func (l *UserRateLimiter) sweepLocked(cutoff time.Time) {
	for subject, entries := range l.history {
		kept := pruneExpired(entries, cutoff)
		if len(kept) == 0 {
			delete(l.history, subject)

			continue
		}

		l.history[subject] = kept
	}

	if len(l.history) >= maxRateTrackedUsers {
		clear(l.history)
	}
}

func pruneExpired(entries []time.Time, cutoff time.Time) []time.Time {
	return slices.DeleteFunc(entries, func(ts time.Time) bool {
		return !ts.After(cutoff)
	})
}

func rateLimitSubjectKey(room, userID string) string {
	trimmedUser := strings.TrimSpace(userID)
	if trimmedUser != "" && !strings.EqualFold(trimmedUser, "unknown") {
		return "u:" + trimmedUser
	}

	return "r:" + strings.TrimSpace(room)
}
