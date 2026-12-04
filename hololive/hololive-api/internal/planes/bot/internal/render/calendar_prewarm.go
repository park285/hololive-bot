package render

import (
	"context"
	"fmt"

	"github.com/kapu/hololive-shared/pkg/domain"
)

type uncachedCalendarPlan struct {
	key  calendarCacheKey
	plan calendarPagePlan
}

func (r *CalendarCardRenderer) PrewarmCalendarImages(ctx context.Context, month, year int, entries []domain.CalendarEntry) (int, error) {
	if r == nil {
		return 0, nil
	}

	if err := ctx.Err(); err != nil {
		return 0, fmt.Errorf("prewarm calendar images: %w", err)
	}

	kindOrder, missingByKind, err := r.collectUncachedCalendarPlans(ctx, month, year, entries)
	if err != nil {
		return 0, err
	}

	warmed := 0

	for _, kind := range kindOrder {
		count, kindErr := r.prewarmCalendarKind(ctx, month, year, kind, missingByKind[kind])
		if kindErr != nil {
			return warmed + count, kindErr
		}

		warmed += count
	}

	return warmed, nil
}

func (r *CalendarCardRenderer) collectUncachedCalendarPlans(
	ctx context.Context,
	month, year int,
	entries []domain.CalendarEntry,
) ([]calendarPageKind, map[calendarPageKind][]uncachedCalendarPlan, error) {
	missingByKind := make(map[calendarPageKind][]uncachedCalendarPlan, 2)
	kindOrder := make([]calendarPageKind, 0, 2)

	for _, themeID := range calendarThemePool {
		if err := ctx.Err(); err != nil {
			return nil, nil, fmt.Errorf("prewarm calendar images: %w", err)
		}

		normalized := normalizeCalendarTheme(themeID)
		plans := r.planPages(month, year, entries, func(calendarPageKind) string {
			return normalized
		})

		for i := range plans {
			plan := plans[i]
			cacheKey := newCalendarPageCacheKey(month, year, plan.kind, plan.themeID, plan.entries)

			if r.isCalendarPageWarm(ctx, cacheKey) {
				continue
			}

			if _, seen := missingByKind[plan.kind]; !seen {
				kindOrder = append(kindOrder, plan.kind)
			}

			missingByKind[plan.kind] = append(missingByKind[plan.kind], uncachedCalendarPlan{
				key:  cacheKey,
				plan: plan,
			})
		}
	}

	return kindOrder, missingByKind, nil
}

func (r *CalendarCardRenderer) prewarmCalendarKind(
	ctx context.Context,
	month, year int,
	kind calendarPageKind,
	items []uncachedCalendarPlan,
) (int, error) {
	if len(items) == 0 || items[0].plan.globalTruncated {
		return 0, nil
	}

	photoResult, err := fetchMemberPhotos(ctx, items[0].plan.entries)
	if err != nil {
		return 0, fmt.Errorf("prewarm calendar photos (%s): %w", kind, err)
	}

	if !photoResult.cachePolicy.diskCacheable || !photoResult.cachePolicy.memoryCacheable {
		return 0, nil
	}

	warmed := 0

	for i := range items {
		if err := ctx.Err(); err != nil {
			return warmed, fmt.Errorf("prewarm calendar images: %w", err)
		}

		item := &items[i]
		if r.hasCachedAlbumQuiet(item.key) {
			continue
		}

		plan := item.plan

		plan.prefetchedPhotos = &photoResult
		plan.skipSharedRead = true

		rendered, renderErr := r.prewarmCoalesced(ctx, item.key, month, year, plan)
		if renderErr != nil {
			return warmed, fmt.Errorf("prewarm calendar page (%s/%s): %w", kind, plan.themeID, renderErr)
		}

		if rendered {
			warmed++
		}
	}

	return warmed, nil
}

func (r *CalendarCardRenderer) isCalendarPageWarm(ctx context.Context, cacheKey calendarCacheKey) bool {
	if r.hasCachedAlbum(cacheKey) {
		return true
	}

	scope := calendarMonthScope{year: cacheKey.year, month: cacheKey.month}
	startGen := r.gen.current(scope)

	pages, ok := r.sharedCachedAlbumPages(ctx, cacheKey, renderPathPrewarm)
	if !ok {
		return false
	}

	if !r.gen.isStale(scope, startGen) {
		r.cache.putPages(cacheKey, pages, startGen)
	}

	return true
}
