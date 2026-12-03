package render

import (
	"context"
	"errors"
	"net/http"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"github.com/kapu/hololive-shared/pkg/domain"
)

type memorySharedCacheStore struct {
	mu   sync.Mutex
	data map[string][]byte
}

func newMemorySharedCacheStore() *memorySharedCacheStore {
	return &memorySharedCacheStore{data: make(map[string][]byte)}
}

func (s *memorySharedCacheStore) Get(_ context.Context, key string) ([]byte, bool, error) {
	s.mu.Lock()
	defer s.mu.Unlock()

	v, ok := s.data[key]
	if !ok {
		return nil, false, nil
	}

	return append([]byte(nil), v...), true, nil
}

func (s *memorySharedCacheStore) Set(_ context.Context, key string, value []byte, _ time.Duration) error {
	s.mu.Lock()
	defer s.mu.Unlock()

	s.data[key] = append([]byte(nil), value...)

	return nil
}

func TestPrewarmCalendarImagesPopulatesValkeyAndSkipsOnRepeat(t *testing.T) {
	store := newMemorySharedCacheStore()
	renderer := NewCalendarCardRenderer(WithCalendarImageCache(store))

	entries := []domain.CalendarEntry{
		{
			Day:  5,
			Kind: domain.CelebrationKindBirthday,
			Member: &domain.Member{
				ID:              1,
				ChannelID:       "UCcaltest1",
				Name:            "Test Member",
				NameKo:          "테스트",
				ShortKoreanName: "테스트",
			},
		},
	}

	warmed, err := renderer.PrewarmCalendarImages(t.Context(), 12, 2026, entries)
	if err != nil {
		t.Fatalf("PrewarmCalendarImages() error = %v", err)
	}

	if warmed != len(calendarThemePool) {
		t.Fatalf("warmed = %d, want %d", warmed, len(calendarThemePool))
	}

	store.mu.Lock()

	valkeyKeys := len(store.data)
	store.mu.Unlock()

	if valkeyKeys != len(calendarThemePool) {
		t.Fatalf("valkey stored keys = %d, want %d", valkeyKeys, len(calendarThemePool))
	}

	secondWarmed, err := renderer.PrewarmCalendarImages(t.Context(), 12, 2026, entries)
	if err != nil {
		t.Fatalf("second PrewarmCalendarImages() error = %v", err)
	}

	if secondWarmed != 0 {
		t.Fatalf("second warmed = %d, want 0", secondWarmed)
	}

	coldRenderer := NewCalendarCardRenderer(WithCalendarImageCache(store))

	afterRestartWarmed, err := coldRenderer.PrewarmCalendarImages(t.Context(), 12, 2026, entries)
	if err != nil {
		t.Fatalf("cold PrewarmCalendarImages() error = %v", err)
	}

	if afterRestartWarmed != 0 {
		t.Fatalf("after-restart warmed = %d, want 0 (Valkey already holds all themes)", afterRestartWarmed)
	}

	for range len(calendarThemePool) + 2 {
		pages, renderErr := coldRenderer.RenderCalendarImagesContext(t.Context(), 12, 2026, entries)
		if renderErr != nil || len(pages) != 1 || !isJPEGData(pages[0]) {
			t.Fatalf("RenderCalendarImagesContext() after warm = len(%d), err=%v", len(pages), renderErr)
		}
	}
}

func TestPrewarmCalendarImagesSkipsUncacheablePhotoFailureAndHonorsCancel(t *testing.T) {
	var requests atomic.Int32

	previous := photoClient

	t.Cleanup(func() { photoClient = previous })

	photoClient = newCalendarPhotoTestClient(calendarPhotoRoundTripFunc(func(_ *http.Request) (*http.Response, error) {
		requests.Add(1)

		return nil, errors.New("photo upstream unavailable")
	}))

	store := newMemorySharedCacheStore()
	renderer := NewCalendarCardRenderer(WithCalendarImageCache(store))
	entries := []domain.CalendarEntry{
		{
			Day:  5,
			Kind: domain.CelebrationKindBirthday,
			Member: &domain.Member{
				ID:              1,
				ChannelID:       "UCcalfail1",
				Name:            "Fail Photo",
				ShortKoreanName: "실패",
				Photo:           "https://yt3.googleusercontent.com/fail-avatar=s88-c",
			},
		},
	}

	warmed, err := renderer.PrewarmCalendarImages(t.Context(), 12, 2026, entries)
	if err != nil {
		t.Fatalf("PrewarmCalendarImages() error = %v", err)
	}

	if warmed != 0 {
		t.Fatalf("warmed = %d, want 0 when photo fetch makes page uncacheable", warmed)
	}

	if requests.Load() != 1 {
		t.Fatalf("photo requests = %d, want 1", requests.Load())
	}

	store.mu.Lock()

	stored := len(store.data)
	store.mu.Unlock()

	if stored != 0 {
		t.Fatalf("valkey stored keys = %d, want 0", stored)
	}

	canceledCtx, cancel := context.WithCancel(t.Context())
	cancel()

	if _, cancelErr := renderer.PrewarmCalendarImages(canceledCtx, 12, 2026, entries); !errors.Is(cancelErr, context.Canceled) {
		t.Fatalf("PrewarmCalendarImages(canceled) error = %v, want context.Canceled", cancelErr)
	}
}
