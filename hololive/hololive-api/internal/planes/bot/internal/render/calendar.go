package render

import (
	"cmp"
	"context"
	"crypto/sha256"
	"fmt"
	"slices"
	"sync"
	"time"

	"golang.org/x/sync/semaphore"

	"github.com/kapu/hololive-api/internal/planes/bot/internal/service/sharedcache"
	"github.com/kapu/hololive-shared/pkg/domain"
	"github.com/kapu/hololive-shared/pkg/service/messagestrings"
)

var calendarDrawSem = semaphore.NewWeighted(1)

type CalendarCardRenderer struct {
	cache       *imageCache[calendarCacheKey]
	gen         *renderGeneration[calendarMonthScope]
	renderMu    sync.Mutex
	inflight    map[calendarCacheKey]*calendarRenderCall
	sharedCache sharedRenderCache
	variants    *variantPicker
	strings     *messagestrings.Store
}

type calendarCachePolicy struct {
	memoryCacheable bool
	diskCacheable   bool
}

type renderedCalendarAlbum struct {
	pages       [][]byte
	cachePolicy calendarCachePolicy
}

type CalendarCardRendererOption func(*CalendarCardRenderer)

func WithCalendarImageCache(store sharedcache.Store) CalendarCardRendererOption {
	return func(r *CalendarCardRenderer) {
		r.sharedCache = sharedRenderCache{store: store, ttl: calendarImageCacheTTL, event: "calendar_image_cache_failed"}
	}
}

func WithCalendarStrings(store *messagestrings.Store) CalendarCardRendererOption {
	return func(r *CalendarCardRenderer) {
		r.strings = store
	}
}

func NewCalendarCardRenderer(options ...CalendarCardRendererOption) *CalendarCardRenderer {
	r := &CalendarCardRenderer{
		cache:    newImageCache[calendarCacheKey](calendarImageCacheLimit, calendarImageCacheMaxBytes, renderCacheCalendar),
		gen:      newRenderGeneration[calendarMonthScope](),
		variants: newVariantPicker(),
	}

	for _, option := range options {
		if option != nil {
			option(r)
		}
	}

	return r
}

func (r *CalendarCardRenderer) AdvanceMonthGeneration(year, month int) uint64 {
	if r == nil || r.gen == nil {
		return 0
	}

	return r.gen.advanceScope(calendarMonthScope{year: year, month: month})
}

func (r *CalendarCardRenderer) AdvanceAllGenerations() uint64 {
	if r == nil || r.gen == nil {
		return 0
	}

	return r.gen.advanceAll()
}

func (r *CalendarCardRenderer) CacheStats() ImageCacheStats {
	if r == nil || r.cache == nil {
		return ImageCacheStats{}
	}

	return r.cache.stats()
}

func (r *CalendarCardRenderer) RenderCalendarImagesContext(ctx context.Context, month, year int, entries []domain.CalendarEntry) ([][]byte, error) {
	if err := ctx.Err(); err != nil {
		return nil, fmt.Errorf("calendar album render request: %w", err)
	}

	plans := r.planPages(month, year, entries, func(kind calendarPageKind) string {
		return r.variants.pick(fmt.Sprintf("%04d-%02d:%s", year, month, kind), calendarThemePool)
	})

	return r.renderPlannedPages(ctx, month, year, plans)
}

func (r *CalendarCardRenderer) RenderCalendarImagesWithTheme(ctx context.Context, month, year int, themeID string, entries []domain.CalendarEntry) ([][]byte, error) {
	if err := ctx.Err(); err != nil {
		return nil, fmt.Errorf("calendar album render request: %w", err)
	}

	normalized := normalizeCalendarTheme(themeID)
	plans := r.planPages(month, year, entries, func(calendarPageKind) string {
		return normalized
	})

	return r.renderPlannedPages(ctx, month, year, plans)
}

func (r *CalendarCardRenderer) planPages(_, _ int, entries []domain.CalendarEntry, pickTheme func(calendarPageKind) string) []calendarPagePlan {
	_, globalTruncated := uniqueCalendarPhotoURLs(entries, calendarPhotoMaxFetches)

	if len(entries) == 0 {
		return []calendarPagePlan{{
			kind:            calendarPageEmpty,
			themeID:         normalizeCalendarTheme(pickTheme(calendarPageEmpty)),
			globalTruncated: globalTruncated,
		}}
	}

	var bdays, annivs []domain.CalendarEntry

	for _, e := range entries {
		if e.Kind == domain.CelebrationKindBirthday {
			bdays = append(bdays, e)
		} else {
			annivs = append(annivs, e)
		}
	}

	plans := make([]calendarPagePlan, 0, 2)

	if len(bdays) > 0 {
		plans = append(plans, calendarPagePlan{
			kind:            calendarPageBirthday,
			isBday:          true,
			themeID:         normalizeCalendarTheme(pickTheme(calendarPageBirthday)),
			entries:         bdays,
			globalTruncated: globalTruncated,
		})
	}

	if len(annivs) > 0 {
		plans = append(plans, calendarPagePlan{
			kind:            calendarPageAnniversary,
			isBday:          false,
			themeID:         normalizeCalendarTheme(pickTheme(calendarPageAnniversary)),
			entries:         annivs,
			globalTruncated: globalTruncated,
		})
	}

	return plans
}

func (r *CalendarCardRenderer) renderPlannedPages(ctx context.Context, month, year int, plans []calendarPagePlan) ([][]byte, error) {
	out := make([][]byte, 0, len(plans))

	for _, plan := range plans {
		startedAt := time.Now()
		cacheKey := newCalendarPageCacheKey(month, year, plan.kind, plan.themeID, plan.entries)

		if cached, ok := r.cachedAlbum(cacheKey); ok && len(cached) > 0 {
			recordRenderDuration(renderCacheCalendar, renderPathRequest, renderOutcomeHit, time.Since(startedAt))

			out = append(out, cached[0])

			continue
		}

		rendered, err := r.renderCoalesced(ctx, cacheKey, month, year, plan)
		if err != nil {
			return nil, fmt.Errorf("render coalesced: %w", err)
		}

		out = append(out, rendered...)
	}

	return out, nil
}

func normalizeCalendarTheme(themeID string) string {
	if slices.Contains(calendarThemePool, themeID) {
		return themeID
	}

	return CalendarThemePrismDaylight
}

func (r *CalendarCardRenderer) renderCalendarPageOnce(ctx context.Context, cacheKey calendarCacheKey, month, year int, plan calendarPagePlan) (calendarRenderOutcomeResult, error) {
	if err := ctx.Err(); err != nil {
		return calendarRenderOutcomeResult{}, fmt.Errorf("calendar album render attempt: %w", err)
	}

	if pages, ok := r.cache.getRawPagesQuiet(cacheKey); ok {
		return calendarRenderOutcomeResult{pages: pages}, nil
	}

	scope := calendarMonthScope{year: year, month: month}
	startGen := r.gen.current(scope)

	if !plan.skipSharedRead {
		pages, hit, sharedErr := r.loadSharedCalendarPages(ctx, cacheKey, scope, startGen, plan.lookupPath())
		if sharedErr != nil {
			return calendarRenderOutcomeResult{}, sharedErr
		}

		if hit {
			return calendarRenderOutcomeResult{pages: pages}, nil
		}
	}

	rendered, err := r.renderSingleCalendarPage(ctx, month, year, plan)
	if err != nil {
		return calendarRenderOutcomeResult{}, fmt.Errorf("render calendar album: %w", err)
	}

	if err := ctx.Err(); err != nil {
		return calendarRenderOutcomeResult{}, fmt.Errorf("after calendar album render: %w", err)
	}

	stored := r.storeRenderedAlbum(ctx, cacheKey, rendered, startGen)

	return calendarRenderOutcomeResult{pages: rendered.pages, rendered: true, stored: stored}, nil
}

func (r *CalendarCardRenderer) loadSharedCalendarPages(
	ctx context.Context,
	cacheKey calendarCacheKey,
	scope calendarMonthScope,
	startGen uint64,
	path string,
) ([][]byte, bool, error) {
	pages, ok := r.sharedCachedAlbumPages(ctx, cacheKey, path)
	if !ok {
		return nil, false, nil
	}

	if err := ctx.Err(); err != nil {
		return nil, false, fmt.Errorf("after shared album cache read: %w", err)
	}

	if !r.gen.isStale(scope, startGen) {
		r.cache.putPages(cacheKey, pages, startGen)
	}

	return pages, true, nil
}

func (r *CalendarCardRenderer) storeRenderedAlbum(ctx context.Context, cacheKey calendarCacheKey, rendered renderedCalendarAlbum, startGen uint64) bool {
	if _, ok := schedulePagesEncodedSize(rendered.pages); !ok {
		return false
	}

	if !rendered.cachePolicy.memoryCacheable && !rendered.cachePolicy.diskCacheable {
		return false
	}

	scope := calendarMonthScope{year: cacheKey.year, month: cacheKey.month}
	sharedKey := calendarAlbumCacheKey(cacheKey)

	var record []byte

	if rendered.cachePolicy.diskCacheable && r.sharedCache.store != nil {
		hash := sha256.Sum256([]byte(cacheKey.entriesHash))

		record = encodeSchedulePages(hash, rendered.pages)
	}

	committed := r.gen.commitShared(scope, sharedKey, startGen, 0, func() {
		if rendered.cachePolicy.memoryCacheable {
			r.cache.putPages(cacheKey, rendered.pages, startGen)
		}

		if record != nil {
			r.sharedCache.write(ctx, sharedKey, record)
		}
	})
	if !committed {
		recordRenderStaleSkip(renderCacheCalendar)

		return false
	}

	return true
}

func (r *CalendarCardRenderer) renderSingleCalendarPage(ctx context.Context, month, year int, plan calendarPagePlan) (renderedCalendarAlbum, error) {
	var (
		photoResult calendarPhotoFetchResult
		err         error
	)

	if plan.prefetchedPhotos != nil {
		photoResult = *plan.prefetchedPhotos
	} else {
		photoResult, err = fetchMemberPhotos(ctx, plan.entries)
		if err != nil {
			return renderedCalendarAlbum{}, fmt.Errorf("fetch member photos: %w", err)
		}
	}

	if plan.globalTruncated {
		photoResult.cachePolicy.markUncacheable()
	}

	if ctxErr := ctx.Err(); ctxErr != nil {
		return renderedCalendarAlbum{}, fmt.Errorf("after member photo fetch: %w", ctxErr)
	}

	fs, err := loadCalendarFontSet()
	if err != nil {
		return renderedCalendarAlbum{}, fmt.Errorf("load calendar fonts: %w", err)
	}

	if ctxErr := ctx.Err(); ctxErr != nil {
		return renderedCalendarAlbum{}, fmt.Errorf("after calendar font load: %w", ctxErr)
	}

	spec := r.buildSinglePageSpec(ctx, month, year, plan, photoResult)

	data, renderErr := renderCalendarPageSerialized(ctx, fs, spec)
	if renderErr != nil {
		return renderedCalendarAlbum{}, fmt.Errorf("render page: %w", renderErr)
	}

	if ctxErr := ctx.Err(); ctxErr != nil {
		return renderedCalendarAlbum{}, fmt.Errorf("after calendar draw: %w", ctxErr)
	}

	return renderedCalendarAlbum{
		pages:       [][]byte{data},
		cachePolicy: photoResult.cachePolicy,
	}, nil
}

func renderCalendarPageSerialized(ctx context.Context, fs *calFontSet, spec calPageSpec) ([]byte, error) {
	if err := calendarDrawSem.Acquire(ctx, 1); err != nil {
		return nil, fmt.Errorf("acquire calendar render lock: %w", err)
	}

	defer calendarDrawSem.Release(1)

	return renderCalendarPagePNG(fs, spec)
}

func (r *CalendarCardRenderer) buildSinglePageSpec(ctx context.Context, month, year int, plan calendarPagePlan, photoResult calendarPhotoFetchResult) calPageSpec {
	var stringsStore *messagestrings.Store

	if r != nil {
		stringsStore = r.strings
	}

	m := newCalendarMetrics(1)

	m.strings = stringsStore

	return calPageSpec{
		year:    year,
		month:   month,
		themeID: normalizeCalendarTheme(plan.themeID),
		isBday:  plan.isBday,
		entries: buildCalEntries(ctx, stringsStore, plan.entries, photoResult.photos),
		empty:   cmp.Or(m.emptyText(ctx), "등록된 기념일이 없습니다."),
	}
}

func entryDisplayName(ctx context.Context, m *calendarMetrics, member *domain.Member) string {
	if member == nil {
		return m.unknownName(ctx)
	}

	if member.ShortKoreanName != "" {
		return member.ShortKoreanName
	}

	if member.NameKo != "" {
		return member.NameKo
	}

	return member.Name
}

func (m *calendarMetrics) calStr(key messagestrings.Key) string {
	return m.strings.Text(key)
}

func (m *calendarMetrics) headerText(_ context.Context, year, month int) string {
	return fmt.Sprintf(m.calStr(messagestrings.CalendarHeaderMonth), year, month)
}

func (m *calendarMetrics) summaryText(_ context.Context, total, birthday, anniversary int) string {
	return fmt.Sprintf(m.calStr(messagestrings.CalendarSummary), total, birthday, anniversary)
}

func (m *calendarMetrics) emptyText(_ context.Context) string {
	return m.calStr(messagestrings.CalendarEmpty)
}

func (m *calendarMetrics) dayText(_ context.Context, month, day int) string {
	return fmt.Sprintf(m.calStr(messagestrings.CalendarDay), month, day)
}

func (m *calendarMetrics) badgeBirthday(_ context.Context) string {
	return m.calStr(messagestrings.CalendarBadgeBirthday)
}

func (m *calendarMetrics) anniversaryBadge(_ context.Context, ordinal int) string {
	return fmt.Sprintf(m.calStr(messagestrings.CalendarBadgeAnniversary), ordinal)
}

func (m *calendarMetrics) unknownName(_ context.Context) string {
	return m.calStr(messagestrings.CalendarUnknown)
}
