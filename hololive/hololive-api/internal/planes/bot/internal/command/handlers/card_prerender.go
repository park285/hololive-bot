package handlers

import (
	"context"
	"log/slog"
	"time"

	handlercore "github.com/kapu/hololive-api/internal/planes/bot/internal/command/handlers/handlercore"
	"github.com/kapu/hololive-api/internal/service/scheduleposter"
	"github.com/kapu/hololive-api/internal/service/scheduleposter/cardtemplate"
	"github.com/kapu/hololive-shared/pkg/domain"
	"github.com/kapu/hololive-shared/pkg/timeutil"
)

const (
	defaultCardPrerenderInterval = 30 * time.Minute
	cardPrerenderItemTimeout     = 2 * time.Minute
)

var calendarPrerenderMonthOffsets = []int{0, 1, -1}

type CalendarPrewarmer interface {
	PrewarmCalendarImages(ctx context.Context, month, year int, entries []domain.CalendarEntry) (int, error)
}

type calendarEntryRefresher interface {
	RefreshMembersWithCelebrationsInMonth(ctx context.Context, month, referenceYear int) ([]domain.CalendarEntry, error)
}

type ScheduleCardPrewarmer interface {
	PrewarmScheduleCards(ctx context.Context, member *domain.Member, schedule scheduleposter.PublishedSchedule, template cardtemplate.ID) (int, error)
}

type CardPrerenderer struct {
	calendarFinder   handlercore.CelebrationCalendarFinder
	calendarRenderer CalendarPrewarmer
	members          domain.MemberDataProvider
	schedulePosters  handlercore.SchedulePosterReader
	scheduleRenderer ScheduleCardPrewarmer
	logger           *slog.Logger
	now              func() time.Time
	interval         time.Duration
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
		schedPrewarmer ScheduleCardPrewarmer
	)

	if prewarmer, ok := calendarRenderer.(CalendarPrewarmer); ok {
		calPrewarmer = prewarmer
	}

	if prewarmer, ok := scheduleRenderer.(ScheduleCardPrewarmer); ok {
		schedPrewarmer = prewarmer
	}

	return &CardPrerenderer{
		calendarFinder:   calendarFinder,
		calendarRenderer: calPrewarmer,
		members:          members,
		schedulePosters:  schedulePosters,
		scheduleRenderer: schedPrewarmer,
		logger:           logger,
		now:              time.Now,
		interval:         defaultCardPrerenderInterval,
		triggerCh:        make(chan struct{}, 1),
	}
}

func (p *CardPrerenderer) Trigger() {
	if p == nil || p.triggerCh == nil {
		return
	}

	select {
	case p.triggerCh <- struct{}{}:
	default:
	}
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
		}
	}
}

func (p *CardPrerenderer) RunOnce(ctx context.Context) (calendarWarmed, scheduleWarmed int) {
	if p == nil || ctx.Err() != nil {
		return 0, 0
	}

	startedAt := time.Now()

	calendarWarmed = p.prerenderCalendars(ctx)
	scheduleWarmed = p.prerenderSchedules(ctx)

	if (calendarWarmed > 0 || scheduleWarmed > 0) && p.logger != nil {
		p.logger.InfoContext(ctx, "Card prerender cycle completed",
			slog.Int("calendar_warmed", calendarWarmed),
			slog.Int("schedule_warmed", scheduleWarmed),
			slog.Int64("duration_ms", time.Since(startedAt).Milliseconds()),
		)
	}

	return calendarWarmed, scheduleWarmed
}

func (p *CardPrerenderer) prerenderCalendars(ctx context.Context) int {
	if p.calendarFinder == nil || p.calendarRenderer == nil {
		return 0
	}

	nowKST := timeutil.ToKST(p.currentTime())
	baseMonth := time.Date(nowKST.Year(), nowKST.Month(), 1, 0, 0, 0, 0, nowKST.Location())
	totalWarmed := 0

	for _, offset := range calendarPrerenderMonthOffsets {
		if ctx.Err() != nil {
			return totalWarmed
		}

		target := baseMonth.AddDate(0, offset, 0)

		totalWarmed += p.prerenderCalendarMonth(ctx, int(target.Month()), target.Year())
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

func (p *CardPrerenderer) prerenderSchedules(ctx context.Context) int {
	if p.members == nil || p.schedulePosters == nil || p.scheduleRenderer == nil {
		return 0
	}

	members, err := p.members.LoadAllMembers(ctx)
	if err != nil {
		if ctx.Err() == nil && p.logger != nil {
			p.logger.WarnContext(ctx, "Schedule prerender member load failed", slog.Any("error", err))
		}

		return 0
	}

	day := jstDay(p.currentTime())
	totalWarmed := 0

	for _, member := range members {
		if ctx.Err() != nil {
			return totalWarmed
		}

		if member == nil || member.IsGraduated {
			continue
		}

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
