package handlers

import (
	"context"
	"errors"
	"log/slog"
	"slices"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"github.com/kapu/hololive-api/internal/service/scheduleposter"
	"github.com/kapu/hololive-api/internal/service/scheduleposter/cardtemplate"
	"github.com/kapu/hololive-shared/pkg/domain"
)

type stubCalendarFinder struct {
	mu    sync.Mutex
	calls [][2]int
}

func (f *stubCalendarFinder) FindMembersWithCelebrationsInMonth(_ context.Context, month, year int) ([]domain.CalendarEntry, error) {
	f.mu.Lock()

	f.calls = append(f.calls, [2]int{year, month})
	f.mu.Unlock()

	return nil, nil
}

type stubCalendarPrewarmer struct {
	mu    sync.Mutex
	calls [][2]int
}

func (r *stubCalendarPrewarmer) RenderCalendarImagesContext(_ context.Context, _, _ int, _ []domain.CalendarEntry) ([][]byte, error) {
	return nil, nil
}

func (r *stubCalendarPrewarmer) PrewarmCalendarImages(_ context.Context, month, year int, _ []domain.CalendarEntry) (int, error) {
	r.mu.Lock()

	r.calls = append(r.calls, [2]int{year, month})
	r.mu.Unlock()

	return 1, nil
}

type stubMemberProvider struct {
	domain.MemberDataProvider

	members []*domain.Member
}

func (p *stubMemberProvider) LoadAllMembers(_ context.Context) ([]*domain.Member, error) {
	return p.members, nil
}

type stubSchedulePosterReader struct {
	byChannel map[string]scheduleposter.PublishedSchedule
}

func (r *stubSchedulePosterReader) PublishedMemberRows(_ context.Context, _ int, channelID string, _ time.Time) (scheduleposter.PublishedSchedule, cardtemplate.ID, bool, error) {
	sched, ok := r.byChannel[channelID]
	if !ok {
		return scheduleposter.PublishedSchedule{}, "", false, nil
	}

	return sched, cardtemplate.Classic, true, nil
}

type stubSchedulePrewarmer struct {
	mu       sync.Mutex
	channels []string
	count    atomic.Int32
	notified chan struct{}
}

func (r *stubSchedulePrewarmer) RenderScheduleCards(_ context.Context, _ *domain.Member, _ scheduleposter.PublishedSchedule, _ cardtemplate.ID) ([][]byte, error) {
	return nil, nil
}

func (r *stubSchedulePrewarmer) RenderScheduleChangeCards(_ context.Context, _ *domain.Member, _ scheduleposter.PublishedSchedule, _ cardtemplate.ID, _ []int64) ([][]byte, error) {
	return nil, nil
}

func (r *stubSchedulePrewarmer) PrewarmScheduleCards(_ context.Context, member *domain.Member, _ scheduleposter.PublishedSchedule, _ cardtemplate.ID) (int, error) {
	r.mu.Lock()

	r.channels = append(r.channels, member.ChannelID)
	r.mu.Unlock()
	r.count.Add(1)

	if r.notified != nil {
		select {
		case r.notified <- struct{}{}:
		default:
		}
	}

	return 2, nil
}

func TestCardPrerendererCoversAdjacentMonthsAndActiveMembers(t *testing.T) {
	finder := &stubCalendarFinder{}
	calRenderer := &stubCalendarPrewarmer{}
	members := &stubMemberProvider{
		members: []*domain.Member{
			{ID: 1, ChannelID: "UCactive1", Name: "Active1"},
			{ID: 2, ChannelID: "UCgraduated", Name: "Graduated", IsGraduated: true},
			{ID: 3, ChannelID: "UCactive2", Name: "Active2"},
		},
	}
	posters := &stubSchedulePosterReader{
		byChannel: map[string]scheduleposter.PublishedSchedule{
			"UCactive1":   {PosterID: 10},
			"UCgraduated": {PosterID: 20},
		},
	}
	schedRenderer := &stubSchedulePrewarmer{}

	prerenderer := NewCardPrerenderer(finder, calRenderer, members, posters, schedRenderer, slog.New(slog.DiscardHandler))

	prerenderer.now = func() time.Time {
		return time.Date(2026, time.December, 3, 18, 0, 0, 0, time.FixedZone("KST", 9*60*60))
	}

	calWarmed, schedWarmed := prerenderer.RunOnce(t.Context())
	if calWarmed != 3 || schedWarmed != 2 {
		t.Fatalf("RunOnce() = (%d, %d), want (3, 2)", calWarmed, schedWarmed)
	}

	wantMonths := [][2]int{{2026, 12}, {2027, 1}, {2026, 11}}
	if !slices.Equal(calRenderer.calls, wantMonths) {
		t.Fatalf("calendar prerender months = %v, want %v", calRenderer.calls, wantMonths)
	}

	if !slices.Equal(schedRenderer.channels, []string{"UCactive1"}) {
		t.Fatalf("schedule prerender channels = %v, want [UCactive1]", schedRenderer.channels)
	}
}

func TestCardPrerendererTriggerWakesBackgroundLoop(t *testing.T) {
	schedRenderer := &stubSchedulePrewarmer{notified: make(chan struct{}, 4)}
	members := &stubMemberProvider{
		members: []*domain.Member{{ID: 1, ChannelID: "UCtrigger", Name: "Trigger"}},
	}
	posters := &stubSchedulePosterReader{
		byChannel: map[string]scheduleposter.PublishedSchedule{"UCtrigger": {PosterID: 1}},
	}

	prerenderer := NewCardPrerenderer(nil, nil, members, posters, schedRenderer, slog.New(slog.DiscardHandler))

	prerenderer.interval = time.Hour

	ctx, cancel := context.WithCancel(t.Context())
	defer cancel()

	done := make(chan struct{})

	go func() {
		defer close(done)

		prerenderer.Run(ctx)
	}()

	select {
	case <-schedRenderer.notified:
	case <-time.After(2 * time.Second):
		t.Fatal("initial prerender did not execute")
	}

	prerenderer.Trigger()

	select {
	case <-schedRenderer.notified:
	case <-time.After(2 * time.Second):
		t.Fatal("triggered prerender did not wake loop")
	}

	if schedRenderer.count.Load() < 2 {
		t.Fatalf("prerender count = %d, want >= 2", schedRenderer.count.Load())
	}

	cancel()
	<-done
}

type stubRefreshingCalendarFinder struct {
	mu           sync.Mutex
	refreshCalls [][2]int
	failMonth    int
}

func (f *stubRefreshingCalendarFinder) FindMembersWithCelebrationsInMonth(_ context.Context, _, _ int) ([]domain.CalendarEntry, error) {
	return nil, errors.New("unexpected cached lookup when refresher is supported")
}

func (f *stubRefreshingCalendarFinder) RefreshMembersWithCelebrationsInMonth(_ context.Context, month, year int) ([]domain.CalendarEntry, error) {
	f.mu.Lock()

	f.refreshCalls = append(f.refreshCalls, [2]int{year, month})
	f.mu.Unlock()

	if month == f.failMonth {
		return nil, errors.New("db query failed")
	}

	return nil, nil
}

func TestCardPrerendererPrefersCalendarRefresherAndContinuesAfterPartialError(t *testing.T) {
	finder := &stubRefreshingCalendarFinder{failMonth: 1}
	calRenderer := &stubCalendarPrewarmer{}
	prerenderer := NewCardPrerenderer(finder, calRenderer, nil, nil, nil, slog.New(slog.DiscardHandler))

	prerenderer.now = func() time.Time {
		return time.Date(2026, time.December, 3, 18, 0, 0, 0, time.FixedZone("KST", 9*60*60))
	}

	calWarmed, schedWarmed := prerenderer.RunOnce(t.Context())
	if calWarmed != 2 || schedWarmed != 0 {
		t.Fatalf("RunOnce() = (%d, %d), want (2, 0)", calWarmed, schedWarmed)
	}

	wantRefresh := [][2]int{{2026, 12}, {2027, 1}, {2026, 11}}
	if !slices.Equal(finder.refreshCalls, wantRefresh) {
		t.Fatalf("refresh calls = %v, want %v", finder.refreshCalls, wantRefresh)
	}

	wantRendered := [][2]int{{2026, 12}, {2026, 11}}
	if !slices.Equal(calRenderer.calls, wantRendered) {
		t.Fatalf("rendered months = %v, want %v", calRenderer.calls, wantRendered)
	}
}
