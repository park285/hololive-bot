package render

import (
	"fmt"
	"testing"

	"github.com/kapu/hololive-api/internal/planes/bot/internal/render/schedulecard"
	"github.com/kapu/hololive-api/internal/service/scheduleposter/cardtemplate"
	"github.com/kapu/hololive-shared/pkg/domain"
)

func benchmarkCalendarEntries() []domain.CalendarEntry {
	entries := make([]domain.CalendarEntry, 0, 12)

	for i := range 12 {
		entries = append(entries, domain.CalendarEntry{
			Day:     (i*2)%28 + 1,
			Kind:    domain.CelebrationKindBirthday,
			Ordinal: i + 1,
			Member: &domain.Member{
				ID:              i + 1,
				ChannelID:       fmt.Sprintf("UCbench%02d", i+1),
				Name:            fmt.Sprintf("Bench Member %02d", i+1),
				NameKo:          fmt.Sprintf("벤치멤버%02d", i+1),
				ShortKoreanName: fmt.Sprintf("벤치%02d", i+1),
				Units:           []string{"JP"},
			},
		})
	}

	return entries
}

func BenchmarkCalendarRenderCold(b *testing.B) {
	fs, err := loadCalendarFontSet()
	if err != nil {
		b.Fatalf("loadCalendarFontSet() error = %v", err)
	}

	renderer := NewCalendarCardRenderer()
	entries := benchmarkCalendarEntries()
	photoResult := calendarPhotoFetchResult{}

	for _, themeID := range []string{CalendarThemePrismDaylight, CalendarThemeShirokamiRisograph} {
		b.Run(themeID, func(b *testing.B) {
			plan := calendarPagePlan{
				kind:    calendarPageBirthday,
				isBday:  true,
				themeID: themeID,
				entries: entries,
			}
			spec := renderer.buildSinglePageSpec(b.Context(), 12, 2026, plan, photoResult)

			b.ReportAllocs()
			b.ResetTimer()

			for b.Loop() {
				out, renderErr := renderCalendarPagePNG(fs, spec)
				if renderErr != nil || len(out) == 0 {
					b.Fatalf("renderCalendarPagePNG() = len(%d), err=%v", len(out), renderErr)
				}
			}
		})
	}
}

func BenchmarkCalendarCacheHit(b *testing.B) {
	renderer := NewCalendarCardRenderer()
	entries := benchmarkCalendarEntries()

	if _, err := renderer.RenderCalendarImagesWithTheme(b.Context(), 12, 2026, CalendarThemePrismDaylight, entries); err != nil {
		b.Fatalf("warm RenderCalendarImagesWithTheme() error = %v", err)
	}

	key := newCalendarPageCacheKey(12, 2026, calendarPageBirthday, CalendarThemePrismDaylight, entries)

	b.ReportAllocs()
	b.ResetTimer()

	for b.Loop() {
		pages, ok := renderer.cachedAlbum(key)
		if !ok || len(pages) == 0 {
			b.Fatal("expected calendar cache hit")
		}
	}
}

func BenchmarkCalendarWarmCheck(b *testing.B) {
	renderer := NewCalendarCardRenderer()
	entries := benchmarkCalendarEntries()

	if _, err := renderer.RenderCalendarImagesWithTheme(b.Context(), 12, 2026, CalendarThemePrismDaylight, entries); err != nil {
		b.Fatalf("warm RenderCalendarImagesWithTheme() error = %v", err)
	}

	key := newCalendarPageCacheKey(12, 2026, calendarPageBirthday, CalendarThemePrismDaylight, entries)
	ctx := b.Context()

	b.ReportAllocs()
	b.ResetTimer()

	for b.Loop() {
		if !renderer.isCalendarPageWarm(ctx, key) {
			b.Fatal("expected warm calendar page")
		}
	}
}

func BenchmarkScheduleCardRenderCold(b *testing.B) {
	member := scheduleCardMember()
	schedule := scheduleCardSchedule(501)
	card := newScheduleCard(member, schedule, nil, nil)

	for _, tc := range []struct {
		name     string
		template cardtemplate.ID
	}{
		{name: "classic", template: cardtemplate.Classic},
		{name: "orbit", template: cardtemplate.Orbit},
	} {
		b.Run(tc.name, func(b *testing.B) {
			ctx := b.Context()

			b.ReportAllocs()
			b.ResetTimer()

			for b.Loop() {
				pages, err := schedulecard.RenderPages(ctx, card, schedulecard.Format3x4, tc.template)
				if err != nil || len(pages) == 0 {
					b.Fatalf("RenderPages() = len(%d), err=%v", len(pages), err)
				}
			}
		})
	}
}

func BenchmarkScheduleCardCacheHit(b *testing.B) {
	renderer := NewScheduleCardRenderer(nil)
	member := scheduleCardMember()
	schedule := scheduleCardSchedule(502)

	if _, err := renderer.PrewarmScheduleCards(b.Context(), member, schedule, cardtemplate.Classic); err != nil {
		b.Fatalf("PrewarmScheduleCards() error = %v", err)
	}

	variants := schedulecard.Variants(member.ChannelID, schedulecard.Format3x4, cardtemplate.Classic)
	variant := ""

	if len(variants) > 0 {
		variant = variants[0]
	}

	key := newScheduleCardKey(member, &schedule, schedulecard.Format3x4, cardtemplate.Classic, variant)

	b.ReportAllocs()
	b.ResetTimer()

	for b.Loop() {
		pages, ok := renderer.cachedPages(key)
		if !ok || len(pages) == 0 {
			b.Fatal("expected schedule card cache hit")
		}
	}
}

func BenchmarkScheduleCardWarmCheck(b *testing.B) {
	renderer := NewScheduleCardRenderer(nil)
	member := scheduleCardMember()
	schedule := scheduleCardSchedule(503)

	if _, err := renderer.PrewarmScheduleCards(b.Context(), member, schedule, cardtemplate.Classic); err != nil {
		b.Fatalf("PrewarmScheduleCards() error = %v", err)
	}

	variants := schedulecard.Variants(member.ChannelID, schedulecard.Format3x4, cardtemplate.Classic)
	variant := ""

	if len(variants) > 0 {
		variant = variants[0]
	}

	key := newScheduleCardKey(member, &schedule, schedulecard.Format3x4, cardtemplate.Classic, variant)
	ctx := b.Context()

	b.ReportAllocs()
	b.ResetTimer()

	for b.Loop() {
		if !renderer.isScheduleCardWarm(ctx, key, member.ChannelID) {
			b.Fatal("expected warm schedule card")
		}
	}
}

func BenchmarkImageCacheLRU(b *testing.B) {
	cache := newImageCache[int](128, 32<<20, "")
	payload := [][]byte{makeTestPNGBytes(64<<10, 'L')}

	for i := range 128 {
		cache.putPages(i, payload, 1)
	}

	b.ReportAllocs()
	b.ResetTimer()

	i := 0

	for b.Loop() {
		key := i % 128
		if !cache.has(key) {
			cache.putPages(key, payload, 1)
		}

		i++
	}
}
