package render

import (
	"context"
	"errors"
	"fmt"

	"github.com/kapu/hololive-api/internal/planes/bot/internal/render/schedulecard"
	"github.com/kapu/hololive-api/internal/service/scheduleposter"
	"github.com/kapu/hololive-api/internal/service/scheduleposter/cardtemplate"
	"github.com/kapu/hololive-shared/pkg/domain"
)

func (r *ScheduleCardRenderer) PrewarmScheduleCards(
	ctx context.Context,
	member *domain.Member,
	schedule scheduleposter.PublishedSchedule,
	template cardtemplate.ID,
) (int, error) {
	if r == nil || member == nil || !template.Valid() {
		return 0, nil
	}

	if err := ctx.Err(); err != nil {
		return 0, fmt.Errorf("prewarm schedule cards: %w", err)
	}

	missing, err := r.collectUncachedScheduleVariants(ctx, member, &schedule, template)
	if err != nil || len(missing) == 0 {
		return 0, err
	}

	return r.prewarmScheduleVariants(ctx, member, &schedule, template, missing)
}

func (r *ScheduleCardRenderer) collectUncachedScheduleVariants(
	ctx context.Context,
	member *domain.Member,
	schedule *scheduleposter.PublishedSchedule,
	template cardtemplate.ID,
) ([]string, error) {
	variants := schedulecard.Variants(member.ChannelID, r.format, template)
	if len(variants) == 0 {
		variants = []string{""}
	}

	missing := make([]string, 0, len(variants))

	for _, variant := range variants {
		if err := ctx.Err(); err != nil {
			return nil, fmt.Errorf("prewarm schedule cards: %w", err)
		}

		key := newScheduleCardKey(member, schedule, r.format, template, variant)
		if r.isScheduleCardWarm(ctx, key, member.ChannelID) {
			continue
		}

		missing = append(missing, variant)
	}

	return missing, nil
}

func (r *ScheduleCardRenderer) prewarmScheduleVariants(
	ctx context.Context,
	member *domain.Member,
	schedule *scheduleposter.PublishedSchedule,
	template cardtemplate.ID,
	missing []string,
) (int, error) {
	var photoURLs []string

	if member.Photo != "" {
		photoURLs = []string{member.Photo}
	}

	photos, err := fetchPhotos(ctx, photoURLs, false)
	if err != nil {
		return 0, fmt.Errorf("prewarm schedule card photo: %w", err)
	}

	if !photos.cachePolicy.memoryCacheable || (member.Photo != "" && photos.photos[member.Photo] == nil) {
		return 0, nil
	}

	warmed := 0

	for _, variant := range missing {
		if err := ctx.Err(); err != nil {
			return warmed, fmt.Errorf("prewarm schedule cards: %w", err)
		}

		key := newScheduleCardKey(member, schedule, r.format, template, variant)

		_, rendered, drawErr := r.renderVariantFlight(ctx, key, member, *schedule, nil, &photos, false, true)
		if drawErr != nil {
			if errors.Is(drawErr, schedulecard.ErrRenderBudget) {
				return warmed, nil
			}

			return warmed, fmt.Errorf("prewarm schedule card variant %q: %w", variant, drawErr)
		}

		if rendered {
			warmed++
		}
	}

	return warmed, nil
}

func (r *ScheduleCardRenderer) isScheduleCardWarm(ctx context.Context, key scheduleCardKey, channelID string) bool {
	if r.hasCachedPages(key) {
		return true
	}

	startGen := r.gen.current(channelID)
	_, ok := r.sharedPagesRaw(ctx, key, channelID, startGen, renderPathPrewarm)

	return ok
}
