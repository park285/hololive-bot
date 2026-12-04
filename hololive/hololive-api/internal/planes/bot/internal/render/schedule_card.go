package render

import (
	"bytes"
	"context"
	"crypto/sha256"
	"errors"
	"fmt"
	"image"
	"log/slog"
	"math/rand/v2"
	"slices"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	"github.com/park285/shared-go/v2/pkg/panicguard"
	"golang.org/x/sync/singleflight"

	"github.com/kapu/hololive-api/internal/planes/bot/internal/render/schedulecard"
	"github.com/kapu/hololive-api/internal/planes/bot/internal/service/sharedcache"
	"github.com/kapu/hololive-api/internal/service/scheduleposter"
	"github.com/kapu/hololive-api/internal/service/scheduleposter/cardtemplate"
	"github.com/kapu/hololive-shared/pkg/domain"
	"github.com/kapu/hololive-shared/pkg/panicscope"
)

const (
	scheduleCardFormat        = schedulecard.Format3x4
	scheduleCardCacheLimit    = 128
	scheduleCardCacheMaxBytes = 64 << 20
	scheduleCardCacheVersion  = "v6"
	scheduleCardCacheTTL      = 7 * 24 * time.Hour
)

type scheduleCardKey struct {
	posterID      int64
	extractedAtNS int64
	changedAtNS   int64
	editedAtNS    int64
	changes       int
	format        schedulecard.Format
	template      cardtemplate.ID
	variant       string
	memberName    string
	photo         string
	highlight     string
}

func (k scheduleCardKey) String() string {
	key := fmt.Sprintf("%d:%d:%d:%d:%d:%s:%s:%q:%q:%q", k.posterID, k.extractedAtNS, k.changedAtNS, k.editedAtNS, k.changes, k.format, k.template, k.variant, k.memberName, k.photo)
	if k.highlight != "" {
		key += ":highlight=" + k.highlight
	}

	return key
}

func (k scheduleCardKey) shared() (string, [sha256.Size]byte) {
	return fmt.Sprintf("bot:schedule:card:%s:%d:%s:%s:%s", scheduleCardCacheVersion, k.posterID, k.format, k.template, k.variant), sha256.Sum256([]byte(k.String()))
}

func (k scheduleCardKey) contentVersion() int64 {
	return max(k.extractedAtNS, k.changedAtNS, k.editedAtNS)
}

func newScheduleCardKey(member *domain.Member, schedule *scheduleposter.PublishedSchedule, format schedulecard.Format, template cardtemplate.ID, variant string) scheduleCardKey {
	key := scheduleCardKey{
		posterID: schedule.PosterID, extractedAtNS: schedule.ExtractedAt.UnixNano(), changes: len(schedule.Changes), format: format,
		template: template, variant: variant, memberName: member.DisplayName(), photo: member.Photo,
	}

	for i := range schedule.Rows {
		if edited := schedule.Rows[i].EditedAt; !edited.IsZero() {
			key.editedAtNS = max(key.editedAtNS, edited.UnixNano())
		}
	}

	for i := range schedule.Changes {
		key.changedAtNS = max(key.changedAtNS, schedule.Changes[i].RecordedAt.UnixNano())

		if edited := schedule.Changes[i].EditedAt; !edited.IsZero() {
			key.editedAtNS = max(key.editedAtNS, edited.UnixNano())
		}
	}

	return key
}

type scheduleFlightResult struct {
	pages    [][]byte
	rendered bool
	stored   bool
}

type ScheduleCardRenderer struct {
	format   schedulecard.Format
	cache    *imageCache[scheduleCardKey]
	gen      *renderGeneration[string]
	shared   sharedRenderCache
	flights  singleflight.Group
	variants *variantPicker
	draw     func(context.Context, schedulecard.Card, schedulecard.Format, cardtemplate.ID) ([][]byte, error)
}

type variantPicker struct {
	mu   sync.Mutex
	last map[string]string
	intN func(int) int
}

func newVariantPicker() *variantPicker {
	return &variantPicker{last: make(map[string]string), intN: rand.IntN}
}

func (p *variantPicker) pick(channelID string, pool []string) string {
	if len(pool) == 0 {
		return ""
	}

	p.mu.Lock()
	defer p.mu.Unlock()

	candidates := slices.DeleteFunc(slices.Clone(pool), func(v string) bool { return v == p.last[channelID] })
	if len(candidates) == 0 {
		candidates = pool
	}

	choice := candidates[p.intN(len(candidates))]

	p.last[channelID] = choice

	return choice
}

func NewScheduleCardRenderer(store sharedcache.Store) *ScheduleCardRenderer {
	r := newScheduleCardRenderer(scheduleCardFormat, scheduleCardCacheLimit, schedulecard.RenderPages)

	r.shared = newScheduleCardSharedCache(store)

	return r
}

func newScheduleCardSharedCache(store sharedcache.Store) sharedRenderCache {
	return sharedRenderCache{store: store, ttl: scheduleCardCacheTTL, event: "schedule_card_cache_failed"}
}

func newScheduleCardRenderer(format schedulecard.Format, cacheLimit int, draw func(context.Context, schedulecard.Card, schedulecard.Format, cardtemplate.ID) ([][]byte, error)) *ScheduleCardRenderer {
	return newScheduleCardRendererWithBudget(format, cacheLimit, scheduleCardCacheMaxBytes, draw)
}

func newScheduleCardRendererWithBudget(
	format schedulecard.Format,
	cacheLimit, cacheMaxBytes int,
	draw func(context.Context, schedulecard.Card, schedulecard.Format, cardtemplate.ID) ([][]byte, error),
) *ScheduleCardRenderer {
	return &ScheduleCardRenderer{
		format:   format,
		cache:    newImageCache[scheduleCardKey](cacheLimit, cacheMaxBytes, renderCacheSchedule),
		gen:      newRenderGeneration[string](),
		variants: newVariantPicker(),
		draw:     draw,
	}
}

func (r *ScheduleCardRenderer) AdvanceChannelGeneration(channelID string) uint64 {
	if r == nil || r.gen == nil {
		return 0
	}

	if channelID == "" {
		return r.gen.advanceAll()
	}

	return r.gen.advanceScope(channelID)
}

func (r *ScheduleCardRenderer) AdvanceAllGenerations() uint64 {
	if r == nil || r.gen == nil {
		return 0
	}

	return r.gen.advanceAll()
}

func (r *ScheduleCardRenderer) CacheStats() ImageCacheStats {
	if r == nil || r.cache == nil {
		return ImageCacheStats{}
	}

	return r.cache.stats()
}

func (r *ScheduleCardRenderer) RenderScheduleCards(ctx context.Context, member *domain.Member, schedule scheduleposter.PublishedSchedule, template cardtemplate.ID) ([][]byte, error) {
	return r.render(ctx, member, schedule, template, nil)
}

func (r *ScheduleCardRenderer) RenderScheduleChangeCards(ctx context.Context, member *domain.Member, schedule scheduleposter.PublishedSchedule, template cardtemplate.ID,
	postIDs []int64,
) ([][]byte, error) {
	if len(postIDs) == 0 || slices.ContainsFunc(postIDs, func(id int64) bool { return id <= 0 }) {
		return nil, fmt.Errorf("%w: highlight post ids must be positive, got %v", schedulecard.ErrInvalidCard, postIDs)
	}

	return r.render(ctx, member, schedule, template, slices.Sorted(slices.Values(postIDs)))
}

func (r *ScheduleCardRenderer) render(ctx context.Context, member *domain.Member, schedule scheduleposter.PublishedSchedule, template cardtemplate.ID,
	highlight []int64,
) ([][]byte, error) {
	if member == nil {
		return nil, errors.New("render schedule card: member is nil")
	}

	if !template.Valid() {
		return nil, fmt.Errorf("%w: unknown template %q", schedulecard.ErrInvalidCard, template)
	}

	if err := ctx.Err(); err != nil {
		return nil, err
	}

	variant := r.variants.pick(member.ChannelID, schedulecard.Variants(member.ChannelID, r.format, template))

	return r.renderVariant(ctx, member, schedule, template, variant, highlight, nil)
}

func (r *ScheduleCardRenderer) renderVariant(
	ctx context.Context,
	member *domain.Member,
	schedule scheduleposter.PublishedSchedule,
	template cardtemplate.ID,
	variant string,
	highlight []int64,
	prefetchedPhotos *calendarPhotoFetchResult,
) ([][]byte, error) {
	key := newScheduleCardKey(member, &schedule, r.format, template, variant)

	key.highlight = highlightKey(highlight)

	pages, _, err := r.renderVariantFlight(ctx, key, member, schedule, highlight, prefetchedPhotos, true, false)

	return pages, err
}

func (r *ScheduleCardRenderer) renderVariantFlight(
	ctx context.Context,
	key scheduleCardKey,
	member *domain.Member,
	schedule scheduleposter.PublishedSchedule,
	highlight []int64,
	prefetchedPhotos *calendarPhotoFetchResult,
	needPages, skipSharedRead bool,
) ([][]byte, bool, error) {
	startedAt := time.Now()
	path := renderPathRequest

	if !needPages {
		path = renderPathPrewarm

		if r.hasCachedPagesQuiet(key) {
			recordRenderDuration(renderCacheSchedule, path, renderOutcomeHit, time.Since(startedAt))

			return nil, false, nil
		}
	} else if pages, ok := r.cachedPages(key); ok {
		recordRenderDuration(renderCacheSchedule, path, renderOutcomeHit, time.Since(startedAt))

		return pages, false, nil
	}

	parent := context.WithoutCancel(ctx)
	flightKey := key.String()

	var isLeader atomic.Bool

	resultCh := r.flights.DoChan(flightKey, func() (any, error) {
		isLeader.Store(true)

		workCtx, cancel := scheduleWorkContext(parent, key.template)
		defer cancel()

		var res scheduleFlightResult

		err := panicguard.RunE(slog.Default(), panicscope.BackgroundTask, "schedule-card-render", func() error {
			var renderErr error

			res, renderErr = r.renderAndStore(workCtx, key, member, schedule, highlight, prefetchedPhotos, skipSharedRead, path)

			if renderErr != nil && errors.Is(renderErr, context.DeadlineExceeded) && workCtx.Err() != nil {
				return context.Cause(workCtx)
			}

			return renderErr
		})
		if err != nil {
			return nil, fmt.Errorf("run shared schedule card render: %w", err)
		}

		return res, nil
	})

	res, err := waitSchedulePages(ctx, key.template, resultCh, needPages)
	if err != nil {
		recordRenderDuration(renderCacheSchedule, path, renderOutcomeError, time.Since(startedAt))

		return nil, false, err
	}

	coalesced := !isLeader.Load()
	outcome := calendarRenderOutcome(coalesced, res.rendered)
	recordRenderDuration(renderCacheSchedule, path, outcome, time.Since(startedAt))

	return res.pages, res.stored && !coalesced, nil
}

func waitSchedulePages(ctx context.Context, template cardtemplate.ID, resultCh <-chan singleflight.Result, needPages bool) (scheduleFlightResult, error) {
	waitCtx := ctx
	if deadline, ok := ctx.Deadline(); ok && template == cardtemplate.Orbit {
		var cancel context.CancelFunc

		waitCtx, cancel = context.WithTimeoutCause(ctx, time.Until(deadline)*3/4, schedulecard.ErrRenderBudget)

		defer cancel()
	}

	var result singleflight.Result

	select {
	case <-waitCtx.Done():
		return scheduleFlightResult{}, fmt.Errorf("wait for schedule card: %w", context.Cause(waitCtx))
	case result = <-resultCh:
	}

	if err := ctx.Err(); err != nil {
		return scheduleFlightResult{}, err
	}

	if result.Err != nil {
		return scheduleFlightResult{}, fmt.Errorf("render schedule card: %w", result.Err)
	}

	res, ok := result.Val.(scheduleFlightResult)
	if !ok || len(res.pages) == 0 {
		return scheduleFlightResult{}, errors.New("render schedule card: missing pages")
	}

	if !needPages {
		res.pages = nil

		return res, nil
	}

	res.pages = cloneSchedulePages(res.pages)

	return res, nil
}

func scheduleWorkContext(parent context.Context, template cardtemplate.ID) (context.Context, context.CancelFunc) {
	const budget = 12 * time.Second

	if template == cardtemplate.Orbit {
		return context.WithTimeoutCause(parent, budget, schedulecard.ErrRenderBudget)
	}

	return context.WithTimeout(parent, photoFetchBudget+budget)
}

func (r *ScheduleCardRenderer) renderAndStore(ctx context.Context, key scheduleCardKey, member *domain.Member, schedule scheduleposter.PublishedSchedule,
	highlight []int64, prefetchedPhotos *calendarPhotoFetchResult, skipSharedRead bool, path string,
) (scheduleFlightResult, error) {
	if pages, ok := r.cache.getRawPagesQuiet(key); ok {
		return scheduleFlightResult{pages: pages}, nil
	}

	startGen := r.gen.current(member.ChannelID)
	cacheable := len(highlight) == 0

	if cacheable && !skipSharedRead {
		if pages, ok := r.sharedPagesRaw(ctx, key, member.ChannelID, startGen, path); ok {
			return scheduleFlightResult{pages: pages}, nil
		}
	}

	return r.drawAndStoreVariant(ctx, key, member, schedule, highlight, prefetchedPhotos, cacheable, startGen)
}

func (r *ScheduleCardRenderer) drawAndStoreVariant(
	ctx context.Context,
	key scheduleCardKey,
	member *domain.Member,
	schedule scheduleposter.PublishedSchedule,
	highlight []int64,
	prefetchedPhotos *calendarPhotoFetchResult,
	cacheable bool,
	startGen uint64,
) (scheduleFlightResult, error) {
	photos, err := resolveSchedulePhotos(ctx, member, prefetchedPhotos)
	if err != nil {
		return scheduleFlightResult{}, err
	}

	photo := photos.photos[member.Photo]
	card := newScheduleCard(member, schedule, photo, highlight)

	card.Variant = key.variant

	if key.template == cardtemplate.Orbit && len(card.Items) > schedulecard.MaxItems {
		return scheduleFlightResult{}, schedulecard.ErrRenderBudget
	}

	pages, err := r.draw(ctx, card, r.format, key.template)
	if err != nil {
		return scheduleFlightResult{}, fmt.Errorf("draw schedule card: %w", err)
	}

	if err := validateScheduleAlbum(pages); err != nil {
		return scheduleFlightResult{}, err
	}

	if !cacheable || !photos.cachePolicy.memoryCacheable || (member.Photo != "" && photo == nil) {
		return scheduleFlightResult{pages: pages, rendered: true}, nil
	}

	stored := r.storeScheduleVariant(ctx, key, member.ChannelID, pages, startGen)

	return scheduleFlightResult{pages: pages, rendered: true, stored: stored}, nil
}

func resolveSchedulePhotos(ctx context.Context, member *domain.Member, prefetchedPhotos *calendarPhotoFetchResult) (calendarPhotoFetchResult, error) {
	if prefetchedPhotos != nil {
		return *prefetchedPhotos, nil
	}

	var photoURLs []string

	if member.Photo != "" {
		photoURLs = []string{member.Photo}
	}

	photos, err := fetchPhotos(ctx, photoURLs, false)
	if err != nil {
		return calendarPhotoFetchResult{}, fmt.Errorf("fetch schedule card photo: %w", err)
	}

	return photos, nil
}

func (r *ScheduleCardRenderer) storeScheduleVariant(ctx context.Context, key scheduleCardKey, channelID string, pages [][]byte, startGen uint64) bool {
	if _, ok := schedulePagesEncodedSize(pages); !ok {
		return false
	}

	sharedKey, hash := key.shared()

	var record []byte

	if r.shared.store != nil {
		record = encodeSchedulePages(hash, pages)
	}

	committed := r.gen.commitShared(channelID, sharedKey, startGen, key.contentVersion(), func() {
		r.cache.putPages(key, pages, startGen)

		if record != nil {
			r.shared.write(ctx, sharedKey, record)
		}
	})
	if !committed {
		recordRenderStaleSkip(renderCacheSchedule)

		return false
	}

	return true
}

func (r *ScheduleCardRenderer) sharedPagesRaw(ctx context.Context, key scheduleCardKey, channelID string, startGen uint64, path string) ([][]byte, bool) {
	if r.shared.store == nil {
		return nil, false
	}

	sharedKey, hash := key.shared()

	record, ok := r.shared.read(ctx, sharedKey)
	if !ok || len(record) <= len(hash) || !bytes.Equal(record[:len(hash)], hash[:]) {
		recordRenderCacheLookup(renderCacheSchedule, renderCacheTierShared, path, renderCacheResultMiss)

		return nil, false
	}

	body := record[len(hash):]

	pages, valid := decodeSchedulePages(body)
	if !valid {
		recordRenderCacheLookup(renderCacheSchedule, renderCacheTierShared, path, renderCacheResultMiss)

		return nil, false
	}

	recordRenderCacheLookup(renderCacheSchedule, renderCacheTierShared, path, renderCacheResultHit)

	if !r.gen.isStale(channelID, startGen) {
		r.cache.putPages(key, pages, startGen)
	}

	return pages, true
}

func validateScheduleAlbum(pages [][]byte) error {
	if len(pages) == 0 || slices.ContainsFunc(pages, func(page []byte) bool { return !isCardImageData(page) }) {
		return errors.New("draw schedule card: missing image page")
	}

	if len(pages) > schedulecard.MaxPages {
		return schedulecard.ErrRenderBudget
	}

	remaining := schedulecard.MaxAlbumBytes

	for _, page := range pages {
		if len(page) > min(remaining, schedulecard.MaxPageBytes) {
			return schedulecard.ErrRenderBudget
		}

		remaining -= len(page)
	}

	return nil
}

func newScheduleCard(member *domain.Member, schedule scheduleposter.PublishedSchedule, photo image.Image, highlight []int64) schedulecard.Card {
	slots := schedule.Slots()
	items := make([]schedulecard.Item, len(slots))

	for i := range slots {
		slot := &slots[i]

		items[i] = schedulecard.Item{
			Day:       slot.Day,
			Start:     slot.Start,
			End:       slot.End,
			Converted: slot.SourceZone != "",
			FromPost:  fromPost(slot),
			Status:    schedulecard.Status(slot.Status),
			Title:     slot.TitleKo,
			With:      slot.WithKo,
			Place:     slot.PlaceKo,
			Tags:      slot.TagsKo,
			Note:      slot.NoteKo,
			Highlight: changedBy(slot, highlight),
		}

		if slot.TimeChanged {
			setTimeChange(&items[i], slot)
		}
	}

	return schedulecard.Card{
		ChannelID:   member.ChannelID,
		MemberName:  member.DisplayName(),
		WeekStart:   schedule.WeekStart.AddDate(0, 0, schedule.RowsDayShift),
		WeekEnd:     schedule.WeekEnd.AddDate(0, 0, schedule.RowsDayShift),
		ExtractedAt: schedule.UpdatedAt(),
		Items:       items,
		Photo:       photo,
	}
}

func setTimeChange(item *schedulecard.Item, slot *scheduleposter.Slot) {
	if slot.Day.Equal(slot.OrigDay) {
		item.PrevStart = slot.OrigStart
	} else {
		item.MovedFrom = slot.OrigDay
	}
}

func changedBy(slot *scheduleposter.Slot, postIDs []int64) bool {
	return slices.ContainsFunc(slot.Steps, func(step scheduleposter.Step) bool { return slices.Contains(postIDs, step.PostID) })
}

func highlightKey(postIDs []int64) string {
	parts := make([]string, len(postIDs))

	for i, id := range postIDs {
		parts[i] = strconv.FormatInt(id, 10)
	}

	return strings.Join(parts, ",")
}

func fromPost(slot *scheduleposter.Slot) bool {
	return slices.ContainsFunc(slot.Steps, func(step scheduleposter.Step) bool {
		return step.Kind == scheduleposter.ChangeAdded || step.Kind == scheduleposter.ChangeMoved || step.Kind == scheduleposter.ChangeOff
	})
}
