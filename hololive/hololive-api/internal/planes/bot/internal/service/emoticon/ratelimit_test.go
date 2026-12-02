package emoticon

import (
	"sync"
	"sync/atomic"
	"testing"
	"time"
)

func TestUserRateLimiterSlidingWindow(t *testing.T) {
	now := time.Date(2026, time.December, 2, 18, 0, 0, 0, time.UTC)

	limiter := NewUserRateLimiter(DefaultUserRateLimit, DefaultUserRateWindow)

	limiter.now = func() time.Time { return now }

	if allowed, retry := limiter.Allow("room-1", "user-1"); !allowed || retry != 0 {
		t.Fatalf("first call = (%v, %v), want (true, 0)", allowed, retry)
	}

	now = now.Add(10 * time.Second)

	if allowed, retry := limiter.Allow("room-1", "user-1"); !allowed || retry != 0 {
		t.Fatalf("second call = (%v, %v), want (true, 0)", allowed, retry)
	}

	now = now.Add(5 * time.Second)

	if allowed, retry := limiter.Allow("room-1", "user-1"); allowed || retry != 45*time.Second {
		t.Fatalf("third call = (%v, %v), want (false, 45s)", allowed, retry)
	}

	if allowed, retry := limiter.Allow("room-1", "user-2"); !allowed || retry != 0 {
		t.Fatalf("other user call = (%v, %v), want (true, 0)", allowed, retry)
	}

	now = now.Add(45 * time.Second)

	if allowed, retry := limiter.Allow("room-1", "user-1"); !allowed || retry != 0 {
		t.Fatalf("call after first slot expiry = (%v, %v), want (true, 0)", allowed, retry)
	}

	if allowed, retry := limiter.Allow("room-1", "user-1"); allowed || retry != 10*time.Second {
		t.Fatalf("fourth call before second slot expiry = (%v, %v), want (false, 10s)", allowed, retry)
	}
}

func TestUserRateLimiterUnknownUserFallsBackToRoom(t *testing.T) {
	now := time.Date(2026, time.December, 2, 18, 0, 0, 0, time.UTC)

	limiter := NewUserRateLimiter(2, time.Minute)

	limiter.now = func() time.Time { return now }

	for range 2 {
		if allowed, _ := limiter.Allow("room-a", "unknown"); !allowed {
			t.Fatal("expected initial calls for unknown user in room-a to be allowed")
		}
	}

	if allowed, _ := limiter.Allow("room-a", "unknown"); allowed {
		t.Fatal("expected third call for unknown user in room-a to be rejected")
	}

	if allowed, _ := limiter.Allow("room-b", "unknown"); !allowed {
		t.Fatal("expected unknown user in different room-b to be allowed")
	}
}

func TestUserRateLimiterConcurrentBurst(t *testing.T) {
	limiter := NewUserRateLimiter(2, time.Minute)

	var (
		wg      sync.WaitGroup
		allowed atomic.Int32
	)

	for range 12 {
		wg.Go(func() {
			if ok, _ := limiter.Allow("room-1", "burst-user"); ok {
				allowed.Add(1)
			}
		})
	}

	wg.Wait()

	if got := allowed.Load(); got != 2 {
		t.Fatalf("concurrent allowed count = %d, want 2", got)
	}
}
