package render

import (
	"bytes"
	"context"
	"crypto/sha256"
	"fmt"
	"image"
	"image/color"
	"image/png"
	"io"
	"net/http"
	"slices"
	"sync"
	"sync/atomic"
	"testing"
	"testing/synctest"
	"time"

	"github.com/prometheus/client_golang/prometheus/testutil"

	"github.com/kapu/hololive-api/internal/planes/bot/internal/render/schedulecard"
	"github.com/kapu/hololive-api/internal/service/scheduleposter"
	"github.com/kapu/hololive-api/internal/service/scheduleposter/cardtemplate"
	"github.com/kapu/hololive-shared/pkg/domain"
)

func makeTestPNGBytes(size int, tag byte) []byte {
	buf := make([]byte, max(size, len(pngSignature)+1))

	copy(buf, pngSignature)

	buf[len(pngSignature)] = tag

	return buf
}

func makeValidPhotoResponse(t *testing.T) *http.Response {
	t.Helper()

	img := image.NewRGBA(image.Rect(0, 0, 16, 16))

	for y := range 16 {
		for x := range 16 {
			img.SetRGBA(x, y, color.RGBA{R: 120, G: 180, B: 240, A: 255})
		}
	}

	var buf bytes.Buffer

	if err := png.Encode(&buf, img); err != nil {
		t.Fatalf("png.Encode() error = %v", err)
	}

	return &http.Response{
		StatusCode: http.StatusOK,
		Header:     http.Header{"Content-Type": []string{"image/png"}},
		Body:       io.NopCloser(bytes.NewReader(buf.Bytes())),
	}
}

func TestImageCacheByteLimitAndLRUEvictionOrder(t *testing.T) {
	t.Parallel()

	cache := newImageCache[string](10, 250, "")

	pA := [][]byte{makeTestPNGBytes(100, 'A')}
	pB := [][]byte{makeTestPNGBytes(100, 'B')}
	pC := [][]byte{makeTestPNGBytes(100, 'C')}

	if !cache.putPages("a", pA, 1) || !cache.putPages("b", pB, 1) {
		t.Fatal("expected initial puts within byte limit to succeed")
	}

	if !cache.has("a") {
		t.Fatal("expected key a to hit and become MRU")
	}

	if !cache.putPages("c", pC, 1) {
		t.Fatal("expected put c to evict LRU key b")
	}

	if cache.has("b") {
		t.Fatal("expected key b to be evicted by byte limit")
	}

	if !cache.has("a") || !cache.has("c") {
		t.Fatal("expected keys a and c to remain cached")
	}

	if oversized := [][]byte{makeTestPNGBytes(300, 'X')}; cache.putPages("x", oversized, 1) {
		t.Fatal("expected oversized entry to be rejected")
	}

	if oversizedUpdate := [][]byte{makeTestPNGBytes(300, 'A')}; cache.putPages("a", oversizedUpdate, 2) {
		t.Fatal("expected oversized update to existing key to be rejected")
	}

	if cache.has("a") {
		t.Fatal("expected oversized update to remove stale existing entry")
	}

	stats := cache.stats()
	if stats.Entries != 1 || stats.Bytes != 100 || stats.EvictionsBytes != 1 {
		t.Fatalf("stats = %+v, want entries=1 bytes=100 evictionsBytes=1", stats)
	}

	if stats.HitRatio() <= 0 {
		t.Fatalf("HitRatio() = %v, want > 0", stats.HitRatio())
	}
}

func TestImageCacheGenerationPreventsStaleOverwrite(t *testing.T) {
	t.Parallel()

	cache := newImageCache[string](8, 4096, "")

	fresh := [][]byte{makeTestPNGBytes(32, 'N')}
	stale := [][]byte{makeTestPNGBytes(32, 'O')}

	if !cache.putPages("k", fresh, 5) {
		t.Fatal("expected generation 5 put to succeed")
	}

	if cache.putPages("k", stale, 4) {
		t.Fatal("expected stale generation 4 put to be rejected")
	}

	got, ok := cache.getPages("k")
	if !ok || len(got) != 1 || !bytes.Equal(got[0], fresh[0]) {
		t.Fatalf("cached value overwritten by stale generation: ok=%v", ok)
	}

	if stats := cache.stats(); stats.StaleSkips != 1 {
		t.Fatalf("StaleSkips = %d, want 1", stats.StaleSkips)
	}
}

func TestRenderGenerationCommitOrderAndRevokeVersion(t *testing.T) {
	t.Parallel()

	gen := newRenderGeneration[string]()

	g1 := gen.current("UC1")
	if !gen.commitShared("UC1", "key:1", g1, 200, nil) {
		t.Fatal("expected initial commit to succeed")
	}

	if gen.commitShared("UC1", "key:1", g1, 100, nil) {
		t.Fatal("expected older contentVersion in same generation to be rejected")
	}

	g2 := gen.advanceScope("UC1")
	if gen.commitShared("UC1", "key:1", g1, 300, nil) {
		t.Fatal("expected stale generation commit to be rejected")
	}

	if !gen.commitShared("UC1", "key:1", g2, 50, nil) {
		t.Fatal("expected newer generation commit to succeed even with lower contentVersion after revoke")
	}
}

func assertScheduleSingleflightCoalesces(t *testing.T, prewarmFirst bool, posterID int64, wantPrewarm int) {
	t.Helper()

	synctest.Test(t, func(t *testing.T) {
		started := make(chan struct{})
		release := make(chan struct{})

		var draws atomic.Int32

		renderer := newScheduleCardRenderer(schedulecard.Format3x4, 16, func(_ context.Context, _ schedulecard.Card, _ schedulecard.Format, _ cardtemplate.ID) ([][]byte, error) {
			if draws.Add(1) == 1 {
				close(started)
				<-release
			}

			return [][]byte{makeTestPNGBytes(64, 'S')}, nil
		})

		member := scheduleCardMember()
		schedule := scheduleCardSchedule(posterID)

		var (
			prewarmCount int
			prewarmErr   error
			reqPages     [][]byte
			reqErr       error
			wg           sync.WaitGroup
		)

		runPrewarm := func() {
			prewarmCount, prewarmErr = renderer.PrewarmScheduleCards(t.Context(), member, schedule, cardtemplate.Orbit)
		}
		runRequest := func() {
			reqPages, reqErr = renderer.RenderScheduleCards(t.Context(), member, schedule, cardtemplate.Orbit)
		}

		if prewarmFirst {
			wg.Go(runPrewarm)
			<-started
			wg.Go(runRequest)
		} else {
			wg.Go(runRequest)
			<-started
			wg.Go(runPrewarm)
		}

		synctest.Wait()
		close(release)
		wg.Wait()

		if prewarmErr != nil || reqErr != nil {
			t.Fatalf("errors: prewarm=%v req=%v", prewarmErr, reqErr)
		}

		if draws.Load() != 1 {
			t.Fatalf("draw count = %d, want 1", draws.Load())
		}

		if prewarmCount != wantPrewarm || len(reqPages) != 1 {
			t.Fatalf("prewarmCount=%d reqPages=%d, want %d and 1", prewarmCount, len(reqPages), wantPrewarm)
		}
	})
}

func TestScheduleCardPrewarmAndRequestShareSingleflight(t *testing.T) {
	t.Parallel()

	assertScheduleSingleflightCoalesces(t, true, 701, 1)
}

func TestScheduleCardRequestAndPrewarmCoalesceReverseOrder(t *testing.T) {
	t.Parallel()

	assertScheduleSingleflightCoalesces(t, false, 702, 0)
}

func TestScheduleCardGenerationPreventsLateStaleOverwrite(t *testing.T) {
	t.Parallel()

	store := newMemorySharedCacheStore()
	v1Started := make(chan struct{})
	v1Release := make(chan struct{})
	v1Page := makeTestPNGBytes(64, '1')
	v2Page := makeTestPNGBytes(64, '2')
	oldTime := time.Date(2026, time.December, 1, 10, 0, 0, 0, time.UTC)
	newTime := time.Date(2026, time.December, 1, 11, 0, 0, 0, time.UTC)

	renderer := newScheduleCardRenderer(schedulecard.Format3x4, 16, func(_ context.Context, card schedulecard.Card, _ schedulecard.Format, _ cardtemplate.ID) ([][]byte, error) {
		if card.ExtractedAt.Equal(oldTime) {
			close(v1Started)
			<-v1Release

			return [][]byte{v1Page}, nil
		}

		return [][]byte{v2Page}, nil
	})

	renderer.shared = newScheduleCardSharedCache(store)

	member := scheduleCardMember()
	schedV1 := scheduleCardSchedule(703)

	schedV1.ExtractedAt = oldTime

	schedV2 := scheduleCardSchedule(703)

	schedV2.ExtractedAt = newTime

	var (
		gotV1 [][]byte
		errV1 error
		wg    sync.WaitGroup
	)

	wg.Go(func() {
		gotV1, errV1 = renderer.RenderScheduleCards(t.Context(), member, schedV1, cardtemplate.Orbit)
	})

	<-v1Started

	renderer.AdvanceChannelGeneration(member.ChannelID)

	gotV2, errV2 := renderer.RenderScheduleCards(t.Context(), member, schedV2, cardtemplate.Orbit)
	if errV2 != nil || len(gotV2) != 1 || !bytes.Equal(gotV2[0], v2Page) {
		t.Fatalf("v2 render failed: len=%d err=%v", len(gotV2), errV2)
	}

	close(v1Release)
	wg.Wait()

	if errV1 != nil || len(gotV1) != 1 || !bytes.Equal(gotV1[0], v1Page) {
		t.Fatalf("v1 render failed: len=%d err=%v", len(gotV1), errV1)
	}

	assertScheduleValkeyRetainsV2(t, renderer, store, member, &schedV1, &schedV2)
}

func assertScheduleValkeyRetainsV2(
	t *testing.T,
	renderer *ScheduleCardRenderer,
	store *memorySharedCacheStore,
	member *domain.Member,
	schedV1, schedV2 *scheduleposter.PublishedSchedule,
) {
	t.Helper()

	keyV1 := newScheduleCardKey(member, schedV1, schedulecard.Format3x4, cardtemplate.Orbit, "")
	if renderer.hasCachedPagesQuiet(keyV1) {
		t.Fatal("stale v1 render must not be stored in memory cache")
	}

	keyV2 := newScheduleCardKey(member, schedV2, schedulecard.Format3x4, cardtemplate.Orbit, "")
	sharedKey, hashV2 := keyV2.shared()

	raw, found, err := store.Get(t.Context(), sharedKey)
	if err != nil || !found || len(raw) <= len(hashV2) || !bytes.Equal(raw[:len(hashV2)], hashV2[:]) {
		t.Fatalf("valkey entry was overwritten by stale v1 render: found=%v err=%v", found, err)
	}
}

func TestCalendarGenerationPreventsLateStaleOverwrite(t *testing.T) {
	previous := photoClient

	t.Cleanup(func() { photoClient = previous })

	v1PhotoStarted := make(chan struct{})
	v1PhotoRelease := make(chan struct{})

	photoClient = newCalendarPhotoTestClient(calendarPhotoRoundTripFunc(func(req *http.Request) (*http.Response, error) {
		if req.URL.Path == "/v1-avatar" {
			close(v1PhotoStarted)
			<-v1PhotoRelease
		}

		return makeValidPhotoResponse(t), nil
	}))

	store := newMemorySharedCacheStore()
	renderer := NewCalendarCardRenderer(WithCalendarImageCache(store))
	entriesV1 := calendarGenerationEntries("Gen V1", "세대1", "https://yt3.googleusercontent.com/v1-avatar")
	entriesV2 := calendarGenerationEntries("Gen V2", "세대2", "https://yt3.googleusercontent.com/v2-avatar")

	var (
		gotV1 [][]byte
		errV1 error
		wg    sync.WaitGroup
	)

	wg.Go(func() {
		gotV1, errV1 = renderer.RenderCalendarImagesWithTheme(t.Context(), 12, 2026, CalendarThemePrismDaylight, entriesV1)
	})

	<-v1PhotoStarted

	renderer.AdvanceMonthGeneration(2026, 12)

	gotV2, errV2 := renderer.RenderCalendarImagesWithTheme(t.Context(), 12, 2026, CalendarThemePrismDaylight, entriesV2)
	if errV2 != nil || len(gotV2) != 1 {
		t.Fatalf("v2 render failed: len=%d err=%v", len(gotV2), errV2)
	}

	close(v1PhotoRelease)
	wg.Wait()

	if errV1 != nil || len(gotV1) != 1 {
		t.Fatalf("v1 render failed: len=%d err=%v", len(gotV1), errV1)
	}

	assertCalendarValkeyRetainsV2(t, renderer, store, entriesV1, entriesV2)
}

func calendarGenerationEntries(name, shortName, photo string) []domain.CalendarEntry {
	return []domain.CalendarEntry{
		{
			Day:  5,
			Kind: domain.CelebrationKindBirthday,
			Member: &domain.Member{
				ID:              1,
				ChannelID:       "UCgen1",
				Name:            name,
				ShortKoreanName: shortName,
				Photo:           photo,
			},
		},
	}
}

func assertCalendarValkeyRetainsV2(
	t *testing.T,
	renderer *CalendarCardRenderer,
	store *memorySharedCacheStore,
	entriesV1, entriesV2 []domain.CalendarEntry,
) {
	t.Helper()

	keyV1 := newCalendarPageCacheKey(12, 2026, calendarPageBirthday, CalendarThemePrismDaylight, entriesV1)
	if renderer.hasCachedAlbumQuiet(keyV1) {
		t.Fatal("stale v1 calendar render must not populate memory cache")
	}

	keyV2 := newCalendarPageCacheKey(12, 2026, calendarPageBirthday, CalendarThemePrismDaylight, entriesV2)
	hashV2 := sha256.Sum256([]byte(keyV2.entriesHash))

	raw, found, err := store.Get(t.Context(), calendarAlbumCacheKey(keyV2))
	if err != nil || !found || len(raw) <= len(hashV2) || !bytes.Equal(raw[:len(hashV2)], hashV2[:]) {
		t.Fatalf("valkey calendar entry was overwritten by stale v1 render: found=%v err=%v", found, err)
	}
}

func TestCalendarPrewarmAndRequestShareSingleflight(t *testing.T) {
	previous := photoClient

	t.Cleanup(func() { photoClient = previous })

	var photoCalls atomic.Int32

	photoClient = newCalendarPhotoTestClient(calendarPhotoRoundTripFunc(func(_ *http.Request) (*http.Response, error) {
		photoCalls.Add(1)

		return makeValidPhotoResponse(t), nil
	}))

	store := newMemorySharedCacheStore()
	renderer := NewCalendarCardRenderer(WithCalendarImageCache(store))

	entries := []domain.CalendarEntry{
		{
			Day:  8,
			Kind: domain.CelebrationKindBirthday,
			Member: &domain.Member{
				ID:              10,
				ChannelID:       "UCsfcal",
				Name:            "SF Cal",
				ShortKoreanName: "싱글",
				Photo:           "https://yt3.googleusercontent.com/sf-avatar",
			},
		},
	}

	var (
		warmed int
		pwErr  error
		pages  [][]byte
		reqErr error
		wg     sync.WaitGroup
	)

	wg.Go(func() {
		warmed, pwErr = renderer.PrewarmCalendarImages(t.Context(), 12, 2026, entries)
	})

	wg.Go(func() {
		pages, reqErr = renderer.RenderCalendarImagesWithTheme(t.Context(), 12, 2026, CalendarThemePrismDaylight, entries)
	})

	wg.Wait()

	if pwErr != nil || reqErr != nil {
		t.Fatalf("errors: prewarm=%v request=%v", pwErr, reqErr)
	}

	if len(pages) != 1 || !isJPEGData(pages[0]) {
		t.Fatalf("unexpected request pages: len=%d", len(pages))
	}

	if warmed > len(calendarThemePool) {
		t.Fatalf("warmed = %d, exceeds theme pool %d", warmed, len(calendarThemePool))
	}
}

func TestRenderCacheHitRatioAndP99Latency(t *testing.T) {
	t.Parallel()

	renderer := newScheduleCardRenderer(schedulecard.Format3x4, 64, func(_ context.Context, _ schedulecard.Card, _ schedulecard.Format, _ cardtemplate.ID) ([][]byte, error) {
		return [][]byte{makeTestPNGBytes(128<<10, 'P')}, nil
	})

	members := make([]*domain.Member, 8)
	schedules := make([]scheduleposter.PublishedSchedule, 8)

	for i := range members {
		members[i] = &domain.Member{
			ID:              i + 1,
			ChannelID:       fmt.Sprintf("UCperf%02d", i+1),
			Name:            fmt.Sprintf("Perf %02d", i+1),
			ShortKoreanName: fmt.Sprintf("성능%02d", i+1),
		}
		schedules[i] = scheduleCardSchedule(int64(800 + i))

		if _, err := renderer.PrewarmScheduleCards(t.Context(), members[i], schedules[i], cardtemplate.Orbit); err != nil {
			t.Fatalf("prewarm %d error = %v", i, err)
		}
	}

	const totalRequests = 400

	durations := make([]time.Duration, totalRequests)
	for i := range totalRequests {
		idx := i % len(members)
		startedAt := time.Now()

		pages, err := renderer.RenderScheduleCards(t.Context(), members[idx], schedules[idx], cardtemplate.Orbit)

		durations[i] = time.Since(startedAt)

		if err != nil || len(pages) != 1 {
			t.Fatalf("request %d failed: len=%d err=%v", i, len(pages), err)
		}
	}

	slices.Sort(durations)

	p50 := durations[totalRequests*50/100]
	p95 := durations[totalRequests*95/100]
	p99 := durations[totalRequests*99/100]
	stats := renderer.CacheStats()

	t.Logf("schedule cache stats: hits=%d misses=%d hit_ratio=%.4f entries=%d bytes=%d p50=%s p95=%s p99=%s",
		stats.Hits, stats.Misses, stats.HitRatio(), stats.Entries, stats.Bytes, p50, p95, p99)

	if stats.Misses != 8 {
		t.Fatalf("Misses = %d, want 8 (1 miss per cold prewarm, no duplicate counting)", stats.Misses)
	}

	if stats.HitRatio() < 0.98 {
		t.Fatalf("Cache Hit Ratio = %.4f, want >= 0.98", stats.HitRatio())
	}

	if p99 > 50*time.Millisecond {
		t.Fatalf("warm cache P99 latency = %s, want <= 50ms", p99)
	}
}

func TestCalendarImageCacheTTLIsThirtyDays(t *testing.T) {
	t.Parallel()

	if calendarImageCacheTTL != 30*24*time.Hour {
		t.Fatalf("calendarImageCacheTTL = %s, want %s", calendarImageCacheTTL, 30*24*time.Hour)
	}
}

type renderCacheLookupCounts struct {
	prewarmMemMiss    float64
	prewarmSharedMiss float64
	prewarmMemHit     float64
	reqMemHit         float64
	reqMemMiss        float64
	reqSharedMiss     float64
}

func snapshotRenderCacheLookups(cache string) renderCacheLookupCounts {
	counter := func(tier, path, result string) float64 {
		return testutil.ToFloat64(botRenderCacheRequestsTotal.WithLabelValues(cache, tier, path, result))
	}

	return renderCacheLookupCounts{
		prewarmMemMiss:    counter(renderCacheTierMemory, renderPathPrewarm, renderCacheResultMiss),
		prewarmSharedMiss: counter(renderCacheTierShared, renderPathPrewarm, renderCacheResultMiss),
		prewarmMemHit:     counter(renderCacheTierMemory, renderPathPrewarm, renderCacheResultHit),
		reqMemHit:         counter(renderCacheTierMemory, renderPathRequest, renderCacheResultHit),
		reqMemMiss:        counter(renderCacheTierMemory, renderPathRequest, renderCacheResultMiss),
		reqSharedMiss:     counter(renderCacheTierShared, renderPathRequest, renderCacheResultMiss),
	}
}

func assertRenderCacheLookupDeltas(t *testing.T, cache string, before, want renderCacheLookupCounts) {
	t.Helper()

	after := snapshotRenderCacheLookups(cache)
	got := renderCacheLookupCounts{
		prewarmMemMiss:    after.prewarmMemMiss - before.prewarmMemMiss,
		prewarmSharedMiss: after.prewarmSharedMiss - before.prewarmSharedMiss,
		prewarmMemHit:     after.prewarmMemHit - before.prewarmMemHit,
		reqMemHit:         after.reqMemHit - before.reqMemHit,
		reqMemMiss:        after.reqMemMiss - before.reqMemMiss,
		reqSharedMiss:     after.reqSharedMiss - before.reqSharedMiss,
	}

	if got != want {
		t.Fatalf("%s lookup deltas = %+v, want %+v", cache, got, want)
	}
}

func TestRenderCacheRequestsMetricSeparatesRequestAndPrewarmPaths(t *testing.T) {
	store := newMemorySharedCacheStore()
	renderer := newScheduleCardRenderer(schedulecard.Format3x4, 16, func(_ context.Context, _ schedulecard.Card, _ schedulecard.Format, _ cardtemplate.ID) ([][]byte, error) {
		return [][]byte{makeTestPNGBytes(64, 'M')}, nil
	})

	renderer.shared = newScheduleCardSharedCache(store)

	member := scheduleCardMember()
	schedWarm := scheduleCardSchedule(901)
	schedColdReq := scheduleCardSchedule(902)
	before := snapshotRenderCacheLookups(renderCacheSchedule)

	if warmed, err := renderer.PrewarmScheduleCards(t.Context(), member, schedWarm, cardtemplate.Orbit); err != nil || warmed != 1 {
		t.Fatalf("cold PrewarmScheduleCards = (%d, %v), want (1, nil)", warmed, err)
	}

	if warmed, err := renderer.PrewarmScheduleCards(t.Context(), member, schedWarm, cardtemplate.Orbit); err != nil || warmed != 0 {
		t.Fatalf("warm PrewarmScheduleCards = (%d, %v), want (0, nil)", warmed, err)
	}

	if pages, err := renderer.RenderScheduleCards(t.Context(), member, schedWarm, cardtemplate.Orbit); err != nil || len(pages) != 1 {
		t.Fatalf("warm RenderScheduleCards = (%d, %v), want (1, nil)", len(pages), err)
	}

	if pages, err := renderer.RenderScheduleCards(t.Context(), member, schedColdReq, cardtemplate.Orbit); err != nil || len(pages) != 1 {
		t.Fatalf("cold RenderScheduleCards = (%d, %v), want (1, nil)", len(pages), err)
	}

	assertRenderCacheLookupDeltas(t, renderCacheSchedule, before, renderCacheLookupCounts{
		prewarmMemMiss:    1,
		prewarmSharedMiss: 1,
		prewarmMemHit:     1,
		reqMemHit:         1,
		reqMemMiss:        1,
		reqSharedMiss:     1,
	})
}

func TestCalendarRenderCacheRequestsMetricSeparatesRequestAndPrewarmPaths(t *testing.T) {
	previous := photoClient

	t.Cleanup(func() { photoClient = previous })

	photoClient = newCalendarPhotoTestClient(calendarPhotoRoundTripFunc(func(_ *http.Request) (*http.Response, error) {
		return makeValidPhotoResponse(t), nil
	}))

	store := newMemorySharedCacheStore()
	renderer := NewCalendarCardRenderer(WithCalendarImageCache(store))
	entriesWarm := calendarGenerationEntries("Cal Warm", "달력웜", "https://yt3.googleusercontent.com/cal-warm")
	entriesCold := calendarGenerationEntries("Cal Cold", "달력콜드", "https://yt3.googleusercontent.com/cal-cold")
	before := snapshotRenderCacheLookups(renderCacheCalendar)

	if warmed, err := renderer.PrewarmCalendarImages(t.Context(), 12, 2026, entriesWarm); err != nil || warmed != len(calendarThemePool) {
		t.Fatalf("cold PrewarmCalendarImages = (%d, %v), want (%d, nil)", warmed, err, len(calendarThemePool))
	}

	if warmed, err := renderer.PrewarmCalendarImages(t.Context(), 12, 2026, entriesWarm); err != nil || warmed != 0 {
		t.Fatalf("warm PrewarmCalendarImages = (%d, %v), want (0, nil)", warmed, err)
	}

	if pages, err := renderer.RenderCalendarImagesWithTheme(t.Context(), 12, 2026, CalendarThemePrismDaylight, entriesWarm); err != nil || len(pages) != 1 {
		t.Fatalf("warm RenderCalendarImagesWithTheme = (%d, %v), want (1, nil)", len(pages), err)
	}

	if pages, err := renderer.RenderCalendarImagesWithTheme(t.Context(), 12, 2026, CalendarThemePrismDaylight, entriesCold); err != nil || len(pages) != 1 {
		t.Fatalf("cold RenderCalendarImagesWithTheme = (%d, %v), want (1, nil)", len(pages), err)
	}

	wantPool := float64(len(calendarThemePool))

	assertRenderCacheLookupDeltas(t, renderCacheCalendar, before, renderCacheLookupCounts{
		prewarmMemMiss:    wantPool,
		prewarmSharedMiss: wantPool,
		prewarmMemHit:     wantPool,
		reqMemHit:         1,
		reqMemMiss:        1,
		reqSharedMiss:     1,
	})
}
