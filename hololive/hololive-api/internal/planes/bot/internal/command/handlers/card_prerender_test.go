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

const (
	testPrerenderChannelActive1 = "UCactive1"
	testPrerenderChannelActive2 = "UCactive2"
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
	err     error
}

func (p *stubMemberProvider) LoadAllMembers(_ context.Context) ([]*domain.Member, error) {
	if p.err != nil {
		return nil, p.err
	}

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
			{ID: 1, ChannelID: testPrerenderChannelActive1, Name: "Active1"},
			{ID: 2, ChannelID: "UCgraduated", Name: "Graduated", IsGraduated: true},
			{ID: 3, ChannelID: testPrerenderChannelActive2, Name: "Active2"},
		},
	}
	posters := &stubSchedulePosterReader{
		byChannel: map[string]scheduleposter.PublishedSchedule{
			testPrerenderChannelActive1: {PosterID: 10},
			"UCgraduated":               {PosterID: 20},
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

	if !slices.Equal(schedRenderer.channels, []string{testPrerenderChannelActive1}) {
		t.Fatalf("schedule prerender channels = %v, want [%s]", schedRenderer.channels, testPrerenderChannelActive1)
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

type stubGenCalendarPrewarmer struct {
	stubCalendarPrewarmer

	genSeq        atomic.Uint64
	monthGenCalls [][2]int
	allGenCalls   int
}

func (r *stubGenCalendarPrewarmer) AdvanceMonthGeneration(year, month int) uint64 {
	r.mu.Lock()
	defer r.mu.Unlock()

	r.monthGenCalls = append(r.monthGenCalls, [2]int{year, month})

	return r.genSeq.Add(1)
}

func (r *stubGenCalendarPrewarmer) AdvanceAllGenerations() uint64 {
	r.mu.Lock()
	defer r.mu.Unlock()

	r.allGenCalls++

	return r.genSeq.Add(1)
}

type stubGenSchedulePrewarmer struct {
	stubSchedulePrewarmer

	genSeq          atomic.Uint64
	channelGenCalls []string
	allGenCalls     int
}

func (r *stubGenSchedulePrewarmer) AdvanceChannelGeneration(channelID string) uint64 {
	r.mu.Lock()
	defer r.mu.Unlock()

	r.channelGenCalls = append(r.channelGenCalls, channelID)

	return r.genSeq.Add(1)
}

func (r *stubGenSchedulePrewarmer) AdvanceAllGenerations() uint64 {
	r.mu.Lock()
	defer r.mu.Unlock()

	r.allGenCalls++

	return r.genSeq.Add(1)
}

func newDirtyTestPrerenderer() (*CardPrerenderer, *stubGenCalendarPrewarmer, *stubGenSchedulePrewarmer, *stubMemberProvider) {
	finder := &stubCalendarFinder{}
	calRenderer := &stubGenCalendarPrewarmer{}
	members := &stubMemberProvider{
		members: []*domain.Member{
			{ID: 1, ChannelID: testPrerenderChannelActive1, Name: "Active1"},
			{ID: 2, ChannelID: testPrerenderChannelActive2, Name: "Active2"},
		},
	}
	posters := &stubSchedulePosterReader{
		byChannel: map[string]scheduleposter.PublishedSchedule{
			testPrerenderChannelActive1: {PosterID: 10},
			testPrerenderChannelActive2: {PosterID: 20},
		},
	}
	schedRenderer := &stubGenSchedulePrewarmer{}

	prerenderer := NewCardPrerenderer(finder, calRenderer, members, posters, schedRenderer, slog.New(slog.DiscardHandler))

	prerenderer.now = func() time.Time {
		return time.Date(2026, time.December, 3, 18, 0, 0, 0, time.FixedZone("KST", 9*60*60))
	}

	return prerenderer, calRenderer, schedRenderer, members
}

func TestCardPrerendererDirtySetOnlyRefreshesChangedChannel(t *testing.T) {
	prerenderer, calRenderer, schedRenderer, _ := newDirtyTestPrerenderer()

	calWarmed, schedWarmed := prerenderer.RunOnce(t.Context())
	if calWarmed != 3 || schedWarmed != 4 {
		t.Fatalf("initial RunOnce() = (%d, %d), want (3, 4)", calWarmed, schedWarmed)
	}

	calRenderer.calls = nil
	schedRenderer.channels = nil

	if c, s := prerenderer.RunOnce(t.Context()); c != 0 || s != 0 {
		t.Fatalf("empty dirty RunOnce() = (%d, %d), want (0, 0)", c, s)
	}

	prerenderer.MarkScheduleChannelDirty(testPrerenderChannelActive2)

	calWarmed, schedWarmed = prerenderer.RunOnce(t.Context())
	if calWarmed != 0 || schedWarmed != 2 {
		t.Fatalf("channel dirty RunOnce() = (%d, %d), want (0, 2)", calWarmed, schedWarmed)
	}

	if len(calRenderer.calls) != 0 || !slices.Equal(schedRenderer.channels, []string{testPrerenderChannelActive2}) {
		t.Fatalf("calls: cal=%v sched=%v", calRenderer.calls, schedRenderer.channels)
	}

	if !slices.Equal(schedRenderer.channelGenCalls, []string{testPrerenderChannelActive2}) {
		t.Fatalf("schedule channelGenCalls = %v", schedRenderer.channelGenCalls)
	}
}

func TestCardPrerendererDirtySetOnlyRefreshesChangedMonthAndRequeuesOnMemberError(t *testing.T) {
	prerenderer, calRenderer, schedRenderer, members := newDirtyTestPrerenderer()

	prerenderer.RunOnce(t.Context())

	calRenderer.calls = nil
	schedRenderer.channels = nil

	prerenderer.MarkCalendarMonthDirty(2026, 12)

	calWarmed, schedWarmed := prerenderer.RunOnce(t.Context())
	if calWarmed != 1 || schedWarmed != 0 {
		t.Fatalf("month dirty RunOnce() = (%d, %d), want (1, 0)", calWarmed, schedWarmed)
	}

	if !slices.Equal(calRenderer.calls, [][2]int{{2026, 12}}) || !slices.Equal(calRenderer.monthGenCalls, [][2]int{{2026, 12}}) {
		t.Fatalf("calendar dirty mismatch: calls=%v gen=%v", calRenderer.calls, calRenderer.monthGenCalls)
	}

	members.err = errors.New("db unavailable")

	prerenderer.MarkScheduleMemberDirty(1)
	prerenderer.RunOnce(t.Context())

	members.err = nil

	_, schedWarmed = prerenderer.RunOnce(t.Context())
	if schedWarmed != 2 || !slices.Equal(schedRenderer.channels, []string{testPrerenderChannelActive1}) {
		t.Fatalf("requeued member dirty RunOnce() = %d channels=%v, want 2 [%s]", schedWarmed, schedRenderer.channels, testPrerenderChannelActive1)
	}
}

func TestCardPrerendererProfileDirtyRefreshesMemberAndCelebrationMonthsOnly(t *testing.T) {
	decBday := time.Date(2000, time.December, 15, 0, 0, 0, 0, time.UTC)
	mayDebut := time.Date(2020, time.May, 1, 0, 0, 0, 0, time.UTC)
	novBday := time.Date(2000, time.November, 20, 0, 0, 0, 0, time.UTC)

	finder := &stubCalendarFinder{}
	calRenderer := &stubGenCalendarPrewarmer{}
	members := &stubMemberProvider{
		members: []*domain.Member{
			{ID: 1, ChannelID: "UCdec", Name: "DecMember", Birthday: &decBday, DebutDate: &mayDebut},
			{ID: 2, ChannelID: "UCnov", Name: "NovGrad", Birthday: &novBday, IsGraduated: true},
			{ID: 3, ChannelID: "UCother", Name: "OtherMember"},
		},
	}
	posters := &stubSchedulePosterReader{
		byChannel: map[string]scheduleposter.PublishedSchedule{
			"UCdec":   {PosterID: 10},
			"UCnov":   {PosterID: 20},
			"UCother": {PosterID: 30},
		},
	}
	schedRenderer := &stubGenSchedulePrewarmer{}

	prerenderer := NewCardPrerenderer(finder, calRenderer, members, posters, schedRenderer, slog.New(slog.DiscardHandler))

	prerenderer.now = func() time.Time {
		return time.Date(2026, time.December, 3, 18, 0, 0, 0, time.FixedZone("KST", 9*60*60))
	}

	prerenderer.RunOnce(t.Context())

	calRenderer.calls = nil
	schedRenderer.channels = nil

	prerenderer.MarkMemberProfileDirty(1)

	calWarmed, schedWarmed := prerenderer.RunOnce(t.Context())
	if calWarmed != 1 || schedWarmed != 2 {
		t.Fatalf("profile dirty RunOnce() = (%d, %d), want (1, 2)", calWarmed, schedWarmed)
	}

	if !slices.Equal(calRenderer.calls, [][2]int{{2026, 12}}) || !slices.Equal(schedRenderer.channels, []string{"UCdec"}) {
		t.Fatalf("profile dirty mismatch: cal=%v sched=%v", calRenderer.calls, schedRenderer.channels)
	}

	calRenderer.calls = nil
	schedRenderer.channels = nil

	prerenderer.MarkMemberProfileDirty(2)

	calWarmed, schedWarmed = prerenderer.RunOnce(t.Context())
	if calWarmed != 1 || schedWarmed != 0 || !slices.Equal(calRenderer.calls, [][2]int{{2026, 11}}) {
		t.Fatalf("graduated profile dirty = (%d, %d) cal=%v, want (1, 0) [[2026 11]]", calWarmed, schedWarmed, calRenderer.calls)
	}
}
