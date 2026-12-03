package render

import (
	"context"
	"errors"
	"net/http"
	"testing"

	"github.com/kapu/hololive-api/internal/planes/bot/internal/render/schedulecard"
	"github.com/kapu/hololive-api/internal/service/scheduleposter/cardtemplate"
	"github.com/kapu/hololive-shared/pkg/domain"
)

func TestPrewarmScheduleCardsRendersAllVariantsOnceAndUsesValkeyAcrossRestarts(t *testing.T) {
	store := newMemorySharedCacheStore()
	drawer := &recordingCardDrawer{}
	renderer := newScheduleCardRenderer(schedulecard.Format3x4, 16, drawer.draw)

	renderer.shared = newScheduleCardSharedCache(store)

	member := &domain.Member{
		ID:              7,
		ChannelID:       kyokoChannel,
		Name:            "Hakuto Kyoko",
		NameKo:          "햐쿠토 쿄코",
		ShortKoreanName: "쿄코",
	}
	schedule := scheduleCardSchedule(42)

	wantVariants := schedulecard.Variants(member.ChannelID, schedulecard.Format3x4, cardtemplate.Classic)
	if len(wantVariants) < 2 {
		t.Fatalf("expected multiple variants for %s, got %v", member.ChannelID, wantVariants)
	}

	warmed, err := renderer.PrewarmScheduleCards(t.Context(), member, schedule, cardtemplate.Classic)
	if err != nil {
		t.Fatalf("PrewarmScheduleCards() error = %v", err)
	}

	if warmed != len(wantVariants) {
		t.Fatalf("warmed = %d, want %d", warmed, len(wantVariants))
	}

	if len(drawer.cards) != len(wantVariants) {
		t.Fatalf("draw calls = %d, want %d", len(drawer.cards), len(wantVariants))
	}

	for range len(wantVariants) * 2 {
		pages, renderErr := renderer.RenderScheduleCards(t.Context(), member, schedule, cardtemplate.Classic)
		if renderErr != nil || len(pages) == 0 {
			t.Fatalf("RenderScheduleCards() = len(%d), err=%v", len(pages), renderErr)
		}
	}

	if len(drawer.cards) != len(wantVariants) {
		t.Fatalf("expected 0 extra draw calls after prewarm, got total %d", len(drawer.cards))
	}

	coldDrawer := &recordingCardDrawer{}
	coldRenderer := newScheduleCardRenderer(schedulecard.Format3x4, 16, coldDrawer.draw)

	coldRenderer.shared = newScheduleCardSharedCache(store)

	afterRestartWarmed, err := coldRenderer.PrewarmScheduleCards(t.Context(), member, schedule, cardtemplate.Classic)
	if err != nil {
		t.Fatalf("cold PrewarmScheduleCards() error = %v", err)
	}

	if afterRestartWarmed != 0 || len(coldDrawer.cards) != 0 {
		t.Fatalf("cold prewarm should hit Valkey without redrawing: warmed=%d draws=%d", afterRestartWarmed, len(coldDrawer.cards))
	}
}

func TestPrewarmScheduleCardsSkipsRenderBudgetError(t *testing.T) {
	drawer := &recordingCardDrawer{err: schedulecard.ErrRenderBudget}
	renderer := newScheduleCardRenderer(schedulecard.Format3x4, 8, drawer.draw)

	warmed, err := renderer.PrewarmScheduleCards(t.Context(), scheduleCardMember(), scheduleCardSchedule(99), cardtemplate.Classic)
	if err != nil {
		t.Fatalf("PrewarmScheduleCards() budget error = %v, want nil", err)
	}

	if warmed != 0 {
		t.Fatalf("warmed = %d, want 0", warmed)
	}
}

func TestPrewarmScheduleCardsSkipsUncacheablePhotoFailureAndHonorsCancel(t *testing.T) {
	previous := photoClient

	t.Cleanup(func() { photoClient = previous })

	photoClient = newCalendarPhotoTestClient(calendarPhotoRoundTripFunc(func(_ *http.Request) (*http.Response, error) {
		return nil, errors.New("photo upstream unavailable")
	}))

	store := newMemorySharedCacheStore()
	drawer := &recordingCardDrawer{}
	renderer := newScheduleCardRenderer(schedulecard.Format3x4, 8, drawer.draw)

	renderer.shared = newScheduleCardSharedCache(store)

	member := scheduleCardMember()

	member.Photo = "https://yt3.googleusercontent.com/schedule-fail=s88-c"

	warmed, err := renderer.PrewarmScheduleCards(t.Context(), member, scheduleCardSchedule(101), cardtemplate.Classic)
	if err != nil {
		t.Fatalf("PrewarmScheduleCards() error = %v", err)
	}

	if warmed != 0 || len(drawer.cards) != 0 {
		t.Fatalf("expected uncacheable photo failure to skip drawing: warmed=%d draws=%d", warmed, len(drawer.cards))
	}

	canceledCtx, cancel := context.WithCancel(t.Context())
	cancel()

	if _, cancelErr := renderer.PrewarmScheduleCards(canceledCtx, member, scheduleCardSchedule(101), cardtemplate.Classic); !errors.Is(cancelErr, context.Canceled) {
		t.Fatalf("PrewarmScheduleCards(canceled) error = %v, want context.Canceled", cancelErr)
	}
}
