package render

import (
	"context"
	"errors"
	"fmt"
	"log/slog"
	"runtime/debug"
	"time"

	"github.com/park285/shared-go/v2/pkg/panicguard"

	"github.com/kapu/hololive-shared/pkg/domain"
	"github.com/kapu/hololive-shared/pkg/panicscope"
)

type calendarRenderOutcomeResult struct {
	pages    [][]byte
	rendered bool
	stored   bool
}

type calendarRenderCall struct {
	done     chan struct{}
	pages    [][]byte
	rendered bool
	stored   bool
	err      error
	cancel   context.CancelFunc
	waiters  int
}

type calendarPagePlan struct {
	kind             calendarPageKind
	isBday           bool
	themeID          string
	entries          []domain.CalendarEntry
	globalTruncated  bool
	prefetchedPhotos *calendarPhotoFetchResult
	skipSharedRead   bool
	path             string
}

func (p calendarPagePlan) lookupPath() string {
	if p.path != "" {
		return p.path
	}

	return renderPathRequest
}

func (r *CalendarCardRenderer) renderCoalesced(ctx context.Context, cacheKey calendarCacheKey, month, year int, plan calendarPagePlan) ([][]byte, error) {
	startedAt := time.Now()
	call, shared := r.acquireCalendarRenderCall(ctx, cacheKey, month, year, plan)

	res, err := r.awaitCalendarRenderCallMode(ctx, cacheKey, call, true)
	if err != nil {
		recordRenderDuration(renderCacheCalendar, renderPathRequest, renderOutcomeError, time.Since(startedAt))

		return nil, fmt.Errorf("await calendar render call: %w", err)
	}

	outcome := calendarRenderOutcome(shared, res.rendered)
	recordRenderDuration(renderCacheCalendar, renderPathRequest, outcome, time.Since(startedAt))

	return res.pages, nil
}

func (r *CalendarCardRenderer) prewarmCoalesced(ctx context.Context, cacheKey calendarCacheKey, month, year int, plan calendarPagePlan) (bool, error) {
	startedAt := time.Now()

	plan.path = renderPathPrewarm

	call, shared := r.acquireCalendarRenderCall(ctx, cacheKey, month, year, plan)

	res, err := r.awaitCalendarRenderCallMode(ctx, cacheKey, call, false)
	if err != nil {
		recordRenderDuration(renderCacheCalendar, renderPathPrewarm, renderOutcomeError, time.Since(startedAt))

		return false, fmt.Errorf("await calendar prewarm call: %w", err)
	}

	outcome := calendarRenderOutcome(shared, res.rendered)
	recordRenderDuration(renderCacheCalendar, renderPathPrewarm, outcome, time.Since(startedAt))

	return res.stored && !shared, nil
}

func calendarRenderOutcome(shared, rendered bool) string {
	if shared {
		return renderOutcomeCoalesced
	}

	if rendered {
		return renderOutcomeRendered
	}

	return renderOutcomeHit
}

func (r *CalendarCardRenderer) acquireCalendarRenderCall(
	ctx context.Context,
	cacheKey calendarCacheKey,
	month, year int,
	plan calendarPagePlan,
) (*calendarRenderCall, bool) {
	r.renderMu.Lock()
	defer r.renderMu.Unlock()

	call := r.inflight[cacheKey]
	shared := call != nil

	if call == nil {
		call = r.startCalendarRenderCall(ctx, cacheKey, month, year, plan)
	}

	call.waiters++

	return call, shared
}

func (r *CalendarCardRenderer) awaitCalendarRenderCall(ctx context.Context, cacheKey calendarCacheKey, call *calendarRenderCall) ([][]byte, error) {
	res, err := r.awaitCalendarRenderCallMode(ctx, cacheKey, call, true)

	return res.pages, err
}

func (r *CalendarCardRenderer) awaitCalendarRenderCallMode(
	ctx context.Context,
	cacheKey calendarCacheKey,
	call *calendarRenderCall,
	needPages bool,
) (calendarRenderOutcomeResult, error) {
	if call == nil {
		return calendarRenderOutcomeResult{}, errors.New("await calendar render: missing call")
	}

	select {
	case <-call.done:
		out, err := completedCalendarRenderPages(call, needPages)
		if err != nil {
			return calendarRenderOutcomeResult{}, fmt.Errorf("completed calendar render pages: %w", err)
		}

		return calendarRenderOutcomeResult{
			pages:    out,
			rendered: call.rendered,
			stored:   call.stored,
		}, nil
	case <-ctx.Done():
		r.cancelCalendarRenderWaiter(cacheKey, call)

		return calendarRenderOutcomeResult{}, fmt.Errorf("await calendar render: %w", ctx.Err())
	}
}

func completedCalendarRenderPages(call *calendarRenderCall, needPages bool) ([][]byte, error) {
	if call == nil {
		return nil, errors.New("await calendar render: missing call")
	}

	if call.err != nil {
		return nil, call.err
	}

	if len(call.pages) == 0 {
		return nil, errors.New("await calendar render: missing image pages")
	}

	if !needPages {
		return nil, nil
	}

	return cloneSchedulePages(call.pages), nil
}

func (r *CalendarCardRenderer) startCalendarRenderCall(ctx context.Context, cacheKey calendarCacheKey, month, year int, plan calendarPagePlan) *calendarRenderCall {
	if r.inflight == nil {
		r.inflight = make(map[calendarCacheKey]*calendarRenderCall)
	}

	workCtx, cancel := context.WithCancel(context.WithoutCancel(ctx))
	call := &calendarRenderCall{done: make(chan struct{}), cancel: cancel}

	r.inflight[cacheKey] = call

	planSnapshot := plan

	planSnapshot.entries = append([]domain.CalendarEntry(nil), plan.entries...)

	go panicguard.Run(slog.Default(), panicscope.BackgroundTask, "calendar-render", func() {
		r.runCalendarRenderCall(workCtx, call, cacheKey, month, year, planSnapshot)
	})

	return call
}

func (r *CalendarCardRenderer) runCalendarRenderCall(ctx context.Context, call *calendarRenderCall, cacheKey calendarCacheKey, month, year int, plan calendarPagePlan) {
	var (
		res calendarRenderOutcomeResult
		err error
	)

	defer func() {
		if recovered := recover(); recovered != nil {
			err = fmt.Errorf("render calendar album: panic type: %T", recovered)
			slog.Default().Error("Calendar render panicked", slog.Group("panic", slog.String("type", fmt.Sprintf("%T", recovered))), slog.String("stack", string(debug.Stack())))
		}

		call.cancel()
		r.renderMu.Lock()

		if r.inflight[cacheKey] == call {
			delete(r.inflight, cacheKey)
		}

		call.pages = res.pages
		call.rendered = res.rendered
		call.stored = res.stored
		call.err = err
		close(call.done)
		r.renderMu.Unlock()
	}()

	res, err = r.renderCalendarPageOnce(ctx, cacheKey, month, year, plan)
}

func (r *CalendarCardRenderer) cancelCalendarRenderWaiter(cacheKey calendarCacheKey, call *calendarRenderCall) {
	if call == nil {
		return
	}

	r.renderMu.Lock()
	defer r.renderMu.Unlock()

	if r.inflight[cacheKey] != call {
		return
	}

	call.waiters--
	if call.waiters == 0 {
		delete(r.inflight, cacheKey)
		call.cancel()
	}
}
