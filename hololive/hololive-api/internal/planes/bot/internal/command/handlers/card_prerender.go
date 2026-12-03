package handlers

import (
	"context"
	"log/slog"
	"sync"
	"time"

	"github.com/prometheus/client_golang/prometheus"
	"github.com/prometheus/client_golang/prometheus/promauto"

	handlercore "github.com/kapu/hololive-api/internal/planes/bot/internal/command/handlers/handlercore"
	"github.com/kapu/hololive-api/internal/service/scheduleposter"
	"github.com/kapu/hololive-api/internal/service/scheduleposter/cardtemplate"
	"github.com/kapu/hololive-shared/pkg/domain"
)

const (
	defaultCardPrerenderInterval = 30 * time.Minute
	cardPrerenderItemTimeout     = 2 * time.Minute
)

var (
	calendarPrerenderMonthOffsets = []int{0, 1, -1}

	botPrerenderDirtyItemsTotal = promauto.NewCounterVec(prometheus.CounterOpts{
		Name: "bot_prerender_dirty_items_total",
		Help: "Total card prerender items processed by kind and scheduling mode.",
	}, []string{"kind", "mode"})
)

type CalendarPrewarmer interface {
	PrewarmCalendarImages(ctx context.Context, month, year int, entries []domain.CalendarEntry) (int, error)
}

type calendarGenerationAdvancer interface {
	AdvanceMonthGeneration(year, month int) uint64
	AdvanceAllGenerations() uint64
}

type calendarEntryRefresher interface {
	RefreshMembersWithCelebrationsInMonth(ctx context.Context, month, referenceYear int) ([]domain.CalendarEntry, error)
}

type ScheduleCardPrewarmer interface {
	PrewarmScheduleCards(ctx context.Context, member *domain.Member, schedule scheduleposter.PublishedSchedule, template cardtemplate.ID) (int, error)
}

type scheduleGenerationAdvancer interface {
	AdvanceChannelGeneration(channelID string) uint64
	AdvanceAllGenerations() uint64
}

type CardPrerenderer struct {
	calendarFinder   handlercore.CelebrationCalendarFinder
	calendarRenderer CalendarPrewarmer
	calendarGen      calendarGenerationAdvancer
	members          domain.MemberDataProvider
	schedulePosters  handlercore.SchedulePosterReader
	scheduleRenderer ScheduleCardPrewarmer
	scheduleGen      scheduleGenerationAdvancer
	logger           *slog.Logger
	now              func() time.Time
	interval         time.Duration
	dirtyMu          sync.Mutex
	dirty            prerenderDirtySet
	triggerCh        chan struct{}
}

func NewCardPrerenderer(
	calendarFinder handlercore.CelebrationCalendarFinder,
	calendarRenderer handlercore.CalendarImageRenderer,
	members domain.MemberDataProvider,
	schedulePosters handlercore.SchedulePosterReader,
	scheduleRenderer handlercore.ScheduleCardRenderer,
	logger *slog.Logger,
) *CardPrerenderer {
	var (
		calPrewarmer   CalendarPrewarmer
		calGen         calendarGenerationAdvancer
		schedPrewarmer ScheduleCardPrewarmer
		schedGen       scheduleGenerationAdvancer
	)

	if prewarmer, ok := calendarRenderer.(CalendarPrewarmer); ok {
		calPrewarmer = prewarmer
	}

	if advancer, ok := calendarRenderer.(calendarGenerationAdvancer); ok {
		calGen = advancer
	}

	if prewarmer, ok := scheduleRenderer.(ScheduleCardPrewarmer); ok {
		schedPrewarmer = prewarmer
	}

	if advancer, ok := scheduleRenderer.(scheduleGenerationAdvancer); ok {
		schedGen = advancer
	}

	return &CardPrerenderer{
		calendarFinder:   calendarFinder,
		calendarRenderer: calPrewarmer,
		calendarGen:      calGen,
		members:          members,
		schedulePosters:  schedulePosters,
		scheduleRenderer: schedPrewarmer,
		scheduleGen:      schedGen,
		logger:           logger,
		now:              time.Now,
		interval:         defaultCardPrerenderInterval,
		dirty: prerenderDirtySet{
			fullCalendar: true,
			fullSchedule: true,
		},
		triggerCh: make(chan struct{}, 1),
	}
}

func (p *CardPrerenderer) Trigger() {
	p.MarkAllDirty()
}

func (p *CardPrerenderer) MarkAllDirty() {
	if p == nil {
		return
	}

	p.dirtyMu.Lock()

	p.dirty.fullCalendar = true
	p.dirty.fullSchedule = true
	p.dirtyMu.Unlock()

	if p.calendarGen != nil {
		p.calendarGen.AdvanceAllGenerations()
	}

	if p.scheduleGen != nil {
		p.scheduleGen.AdvanceAllGenerations()
	}

	p.signalTrigger()
}

func (p *CardPrerenderer) MarkCalendarMonthDirty(year, month int) {
	if p == nil {
		return
	}

	if year <= 0 || month < 1 || month > 12 {
		p.dirtyMu.Lock()

		p.dirty.fullCalendar = true
		p.dirtyMu.Unlock()

		if p.calendarGen != nil {
			p.calendarGen.AdvanceAllGenerations()
		}

		p.signalTrigger()

		return
	}

	p.dirtyMu.Lock()

	if p.dirty.calendarMonths == nil {
		p.dirty.calendarMonths = make(map[CalendarMonth]struct{})
	}

	p.dirty.calendarMonths[CalendarMonth{Year: year, Month: month}] = struct{}{}
	p.dirtyMu.Unlock()

	if p.calendarGen != nil {
		p.calendarGen.AdvanceMonthGeneration(year, month)
	}

	p.signalTrigger()
}

func (p *CardPrerenderer) MarkScheduleChannelDirty(channelID string) {
	if p == nil {
		return
	}

	if channelID == "" {
		p.markAllScheduleDirty()

		return
	}

	p.dirtyMu.Lock()

	if p.dirty.scheduleChans == nil {
		p.dirty.scheduleChans = make(map[string]struct{})
	}

	p.dirty.scheduleChans[channelID] = struct{}{}
	p.dirtyMu.Unlock()

	if p.scheduleGen != nil {
		p.scheduleGen.AdvanceChannelGeneration(channelID)
	}

	p.signalTrigger()
}

func (p *CardPrerenderer) MarkScheduleMemberDirty(memberID int) {
	if p == nil {
		return
	}

	if memberID <= 0 {
		p.markAllScheduleDirty()

		return
	}

	p.dirtyMu.Lock()

	if p.dirty.scheduleMembers == nil {
		p.dirty.scheduleMembers = make(map[int]struct{})
	}

	p.dirty.scheduleMembers[memberID] = struct{}{}
	p.dirtyMu.Unlock()

	if p.scheduleGen != nil {
		p.scheduleGen.AdvanceAllGenerations()
	}

	p.signalTrigger()
}

func (p *CardPrerenderer) MarkMemberProfileDirty(memberID int, channelIDs ...string) {
	if p == nil {
		return
	}

	validChannels := nonEmptyStrings(channelIDs)
	if memberID <= 0 && len(validChannels) == 0 {
		p.MarkAllDirty()

		return
	}

	p.recordProfileDirty(memberID, validChannels)
	p.advanceProfileGenerations(memberID, validChannels)
	p.signalTrigger()
}

func (p *CardPrerenderer) recordProfileDirty(memberID int, channels []string) {
	p.dirtyMu.Lock()
	defer p.dirtyMu.Unlock()

	if memberID > 0 {
		if p.dirty.profileMembers == nil {
			p.dirty.profileMembers = make(map[int]struct{})
		}

		p.dirty.profileMembers[memberID] = struct{}{}
	}

	if len(channels) > 0 {
		if p.dirty.profileChans == nil {
			p.dirty.profileChans = make(map[string]struct{})
		}

		for _, channelID := range channels {
			p.dirty.profileChans[channelID] = struct{}{}
		}
	}
}

func (p *CardPrerenderer) advanceProfileGenerations(memberID int, channels []string) {
	if p.calendarGen != nil {
		p.calendarGen.AdvanceAllGenerations()
	}

	if p.scheduleGen == nil {
		return
	}

	if memberID > 0 {
		p.scheduleGen.AdvanceAllGenerations()

		return
	}

	for _, channelID := range channels {
		p.scheduleGen.AdvanceChannelGeneration(channelID)
	}
}

func (p *CardPrerenderer) markAllScheduleDirty() {
	p.dirtyMu.Lock()

	p.dirty.fullSchedule = true
	p.dirtyMu.Unlock()

	if p.scheduleGen != nil {
		p.scheduleGen.AdvanceAllGenerations()
	}

	p.signalTrigger()
}

func (p *CardPrerenderer) markPeriodicFullDirty() {
	p.dirtyMu.Lock()

	p.dirty.fullCalendar = true
	p.dirty.fullSchedule = true
	p.dirtyMu.Unlock()
}

func (p *CardPrerenderer) requeueMemberDirty(batch *prerenderDirtySet) {
	p.dirtyMu.Lock()

	p.dirty.mergeMemberWork(batch)
	p.dirtyMu.Unlock()
}

func (p *CardPrerenderer) signalTrigger() {
	if p == nil || p.triggerCh == nil {
		return
	}

	select {
	case p.triggerCh <- struct{}{}:
	default:
	}
}

func (p *CardPrerenderer) drainDirty() prerenderDirtySet {
	p.dirtyMu.Lock()

	batch := p.dirty

	p.dirty = prerenderDirtySet{}
	p.dirtyMu.Unlock()

	return batch
}

func (p *CardPrerenderer) Run(ctx context.Context) {
	if p == nil {
		return
	}

	interval := p.interval
	if interval <= 0 {
		interval = defaultCardPrerenderInterval
	}

	ticker := time.NewTicker(interval)
	defer ticker.Stop()

	for {
		p.RunOnce(ctx)

		select {
		case <-ctx.Done():
			return
		case <-p.triggerCh:
		case <-ticker.C:
			p.markPeriodicFullDirty()
		}
	}
}

func (p *CardPrerenderer) RunOnce(ctx context.Context) (calendarWarmed, scheduleWarmed int) {
	if p == nil || ctx.Err() != nil {
		return 0, 0
	}

	batch := p.drainDirty()
	if batch.empty() {
		return 0, 0
	}

	startedAt := time.Now()
	now := p.currentTime()
	adjacent := adjacentCalendarMonths(now)

	targetMembers, profileMonths, fallbackFullCalendar := p.resolveDirtyMembers(ctx, &batch, adjacent)
	if fallbackFullCalendar {
		batch.fullCalendar = true
	}

	calendarTargets, calendarMode := resolveDirtyCalendarMonths(&batch, adjacent, profileMonths)

	calendarWarmed = p.prerenderCalendarTargets(ctx, calendarTargets, calendarMode)

	scheduleMode := "dirty"

	if batch.fullSchedule {
		scheduleMode = "full"
	}

	scheduleWarmed = p.prerenderMemberSchedules(ctx, targetMembers, jstDay(now), scheduleMode)

	if (calendarWarmed > 0 || scheduleWarmed > 0) && p.logger != nil {
		p.logger.InfoContext(ctx, "Card prerender cycle completed",
			slog.Int("calendar_warmed", calendarWarmed),
			slog.Int("schedule_warmed", scheduleWarmed),
			slog.String("calendar_mode", calendarMode),
			slog.String("schedule_mode", scheduleMode),
			slog.Int64("duration_ms", time.Since(startedAt).Milliseconds()),
		)
	}

	return calendarWarmed, scheduleWarmed
}

func (p *CardPrerenderer) resolveDirtyMembers(
	ctx context.Context,
	batch *prerenderDirtySet,
	adjacent []CalendarMonth,
) ([]*domain.Member, map[CalendarMonth]struct{}, bool) {
	if !batch.needsMembers() {
		return nil, nil, false
	}

	hasProfileDirty := batch.hasProfileDirty()

	if p.members == nil {
		return nil, nil, hasProfileDirty
	}

	allMembers, err := p.members.LoadAllMembers(ctx)
	if err != nil {
		if ctx.Err() == nil {
			p.requeueMemberDirty(batch)

			if p.logger != nil {
				p.logger.WarnContext(ctx, "Schedule prerender member load failed", slog.Any("error", err))
			}
		}

		return nil, nil, hasProfileDirty
	}

	return selectDirtyMembers(allMembers, batch, adjacent)
}

func (p *CardPrerenderer) prerenderCalendarTargets(ctx context.Context, targets []CalendarMonth, mode string) int {
	if p.calendarFinder == nil || p.calendarRenderer == nil || len(targets) == 0 {
		return 0
	}

	totalWarmed := 0

	for _, target := range targets {
		if ctx.Err() != nil {
			return totalWarmed
		}

		botPrerenderDirtyItemsTotal.WithLabelValues("calendar", mode).Inc()

		totalWarmed += p.prerenderCalendarMonth(ctx, target.Month, target.Year)
	}

	return totalWarmed
}

func (p *CardPrerenderer) prerenderCalendarMonth(ctx context.Context, month, year int) int {
	itemCtx, cancel := context.WithTimeout(ctx, cardPrerenderItemTimeout)
	defer cancel()

	var (
		entries []domain.CalendarEntry
		err     error
	)

	if refresher, ok := p.calendarFinder.(calendarEntryRefresher); ok {
		entries, err = refresher.RefreshMembersWithCelebrationsInMonth(itemCtx, month, year)
	} else {
		entries, err = p.calendarFinder.FindMembersWithCelebrationsInMonth(itemCtx, month, year)
	}

	if err != nil {
		if ctx.Err() == nil && p.logger != nil {
			p.logger.WarnContext(ctx, "Calendar prerender query failed",
				slog.Int("year", year),
				slog.Int("month", month),
				slog.Any("error", err),
			)
		}

		return 0
	}

	warmed, err := p.calendarRenderer.PrewarmCalendarImages(itemCtx, month, year, entries)
	if err != nil && ctx.Err() == nil && p.logger != nil {
		p.logger.WarnContext(ctx, "Calendar prerender failed",
			slog.Int("year", year),
			slog.Int("month", month),
			slog.Int("warmed", warmed),
			slog.Any("error", err),
		)
	}

	return warmed
}

func (p *CardPrerenderer) prerenderMemberSchedules(ctx context.Context, members []*domain.Member, day time.Time, mode string) int {
	if p.schedulePosters == nil || p.scheduleRenderer == nil || len(members) == 0 {
		return 0
	}

	totalWarmed := 0

	for _, member := range members {
		if ctx.Err() != nil {
			return totalWarmed
		}

		if member == nil || member.IsGraduated {
			continue
		}

		botPrerenderDirtyItemsTotal.WithLabelValues("schedule", mode).Inc()

		totalWarmed += p.prerenderMemberSchedule(ctx, member, day)
	}

	return totalWarmed
}

func (p *CardPrerenderer) prerenderMemberSchedule(ctx context.Context, member *domain.Member, day time.Time) int {
	itemCtx, cancel := context.WithTimeout(ctx, cardPrerenderItemTimeout)
	defer cancel()

	schedule, template, found, err := p.schedulePosters.PublishedMemberRows(itemCtx, member.ID, member.ChannelID, day)
	if err != nil {
		if ctx.Err() == nil && p.logger != nil {
			p.logger.WarnContext(ctx, "Schedule prerender load failed",
				slog.String("channel_id", member.ChannelID),
				slog.Any("error", err),
			)
		}

		return 0
	}

	if !found {
		return 0
	}

	warmed, err := p.scheduleRenderer.PrewarmScheduleCards(itemCtx, member, schedule, template)
	if err != nil && ctx.Err() == nil && p.logger != nil {
		p.logger.WarnContext(ctx, "Schedule prerender failed",
			slog.String("channel_id", member.ChannelID),
			slog.Int("warmed", warmed),
			slog.Any("error", err),
		)
	}

	return warmed
}

func (p *CardPrerenderer) currentTime() time.Time {
	if p != nil && p.now != nil {
		return p.now()
	}

	return time.Now()
}
