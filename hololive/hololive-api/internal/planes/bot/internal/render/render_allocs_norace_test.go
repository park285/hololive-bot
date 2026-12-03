//go:build !race

package render

import (
	"context"
	"testing"

	"github.com/kapu/hololive-api/internal/planes/bot/internal/render/schedulecard"
	"github.com/kapu/hololive-api/internal/service/scheduleposter/cardtemplate"
)

func TestCacheWarmCheckZeroAllocs(t *testing.T) {
	calRenderer := NewCalendarCardRenderer()
	entries := benchmarkCalendarEntries()

	if _, err := calRenderer.RenderCalendarImagesWithTheme(t.Context(), 12, 2026, CalendarThemePrismDaylight, entries); err != nil {
		t.Fatalf("warm RenderCalendarImagesWithTheme() error = %v", err)
	}

	calKey := newCalendarPageCacheKey(12, 2026, calendarPageBirthday, CalendarThemePrismDaylight, entries)
	ctx := t.Context()

	if allocs := testing.AllocsPerRun(200, func() {
		if !calRenderer.isCalendarPageWarm(ctx, calKey) {
			t.Fatal("expected warm calendar page")
		}
	}); allocs != 0 {
		t.Fatalf("isCalendarPageWarm allocs = %.1f, want 0", allocs)
	}

	schedRenderer := newScheduleCardRenderer(schedulecard.Format3x4, 16, func(_ context.Context, _ schedulecard.Card, _ schedulecard.Format, _ cardtemplate.ID) ([][]byte, error) {
		return [][]byte{makeTestPNGBytes(64<<10, 'Z')}, nil
	})
	member := scheduleCardMember()
	schedule := scheduleCardSchedule(901)

	if _, err := schedRenderer.PrewarmScheduleCards(ctx, member, schedule, cardtemplate.Orbit); err != nil {
		t.Fatalf("PrewarmScheduleCards() error = %v", err)
	}

	schedKey := newScheduleCardKey(member, &schedule, schedulecard.Format3x4, cardtemplate.Orbit, "")

	if allocs := testing.AllocsPerRun(200, func() {
		if !schedRenderer.isScheduleCardWarm(ctx, schedKey, member.ChannelID) {
			t.Fatal("expected warm schedule card")
		}
	}); allocs != 0 {
		t.Fatalf("isScheduleCardWarm allocs = %.1f, want 0", allocs)
	}
}
