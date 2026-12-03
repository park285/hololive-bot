package scheduleposter

import (
	"context"
	"crypto/tls"
	"errors"
	"fmt"
	"log/slog"
	"maps"
	"net"
	"net/http"
	"reflect"
	"slices"
	"time"

	"cloud.google.com/go/auth"
	"github.com/park285/shared-go/v2/pkg/retry"
	"google.golang.org/genai"

	posterstore "github.com/kapu/hololive-api/internal/service/scheduleposter"
	"github.com/kapu/hololive-shared/pkg/domain"
)

const (
	stageChangeDecision  = "change_decision"
	stageChangeMatch     = "change_match"
	stageChangeTranslate = "change_translate"
	changeBatch          = 20
	changePostBudget     = 10 * time.Minute
	changeGiveUpAfter    = 6 * time.Hour
)

const (
	pauseCollect  = "collect"
	pauseDecision = "decision"
	pauseMatch    = "match"
)

var changeServiceCodes = []int{
	http.StatusBadRequest, http.StatusUnauthorized, http.StatusForbidden, http.StatusNotFound, http.StatusTooManyRequests, http.StatusServiceUnavailable,
}

type postOutcome int

const (
	postNext postOutcome = iota
	postMatch
	postStop
)

type changeLoopState struct {
	collected      map[string]collectMark
	judging        map[judgeKey]time.Time
	matches        map[matchKey]matchEntry
	mentions       map[string]map[int64]posterstore.Post
	stagedMentions map[judgeKey][]guestMention
}

type judgeKey struct {
	channelID string
	postID    int64
}

type matchKey struct {
	channelID string
	postID    int64
	posterID  int64
	rowsAt    int64
}

type matchEntry struct {
	firstTried time.Time
	done       matchDone
}

type matchProgress int

const (
	matchNone matchProgress = iota
	matchJudged
	matchReady
)

type matchDone struct {
	progress matchProgress
	prior    []posterstore.Change
	result   posterstore.MatchResult
	report   translationReport
}

type changeRoster struct {
	members []*domain.Member
	err     error
	loaded  bool
}

func (r *changeRoster) load(ctx context.Context, source memberSource) ([]*domain.Member, error) {
	if !r.loaded {
		r.members, r.err = source.GetAllMembers(ctx)
		r.loaded = true
	}

	return r.members, r.err
}

func (s *Service) detectsChanges() bool {
	return s.classifier != nil && s.config.ChangePollSeconds > 0
}

func (s *Service) detectChanges(ctx context.Context) error {
	now := s.now()
	roster := &changeRoster{}

	if s.changeLoop.collected == nil {
		s.changeLoop = changeLoopState{
			collected: map[string]collectMark{}, judging: map[judgeKey]time.Time{}, matches: map[matchKey]matchEntry{},
			mentions: map[string]map[int64]posterstore.Post{}, stagedMentions: map[judgeKey][]guestMention{},
		}
	}

	s.changeLoop.dropMentionsBefore(now.Add(-lookback))

	var (
		errs   []error
		paused bool
	)

	for _, target := range s.config.Targets {
		stage, err := s.detectTarget(ctx, target, postedDate(now), roster)
		if ctx.Err() != nil {
			return errors.Join(append(errs, ctx.Err())...)
		}

		if err == nil {
			continue
		}

		if stage == "" {
			errs = append(errs, err)

			continue
		}

		s.logger.Warn("Schedule poster change detection paused",
			slog.String("stage", stage), slog.String("channel_id", target.ChannelID), slog.Any("error", err))

		if errors.Is(err, errChangeServiceFailed) {
			paused = true

			break
		}
	}

	if _, err := s.ledger.PurgePosts(ctx, now.Add(-retention), purgeBatch); err != nil {
		errs = append(errs, err)
	}

	switch {
	case ctx.Err() != nil:
	case paused:
		changeCyclesTotal.WithLabelValues(changeCyclePaused).Inc()
	case len(errs) == 0:
		changeCyclesTotal.WithLabelValues(changeCycleCompleted).Inc()
		changeLastCompleted.Set(float64(s.now().Unix()))
	default:
		changeCyclesTotal.WithLabelValues(changeCycleStoreError).Inc()
	}

	return errors.Join(errs...)
}

func (s *Service) detectTarget(ctx context.Context, target Target, today time.Time, roster *changeRoster) (string, error) {
	schedule, ok, err := s.changes.PublishedRows(ctx, target.ChannelID, today)
	if err != nil {
		return "", fmt.Errorf("load published schedule rows for changes: %w", err)
	}

	if !ok {
		return "", nil
	}

	if slices.ContainsFunc(schedule.Rows, func(row posterstore.Row) bool { return row.SourceZone != "" }) {
		s.logger.Info("Schedule poster change detection skipped",
			slog.String("channel_id", target.ChannelID), slog.String("reason", "unsupported_zone"))

		return "", nil
	}

	err = s.storePosts(ctx, target, &schedule, roster)
	if err != nil {
		return "", err
	}

	pending, err := s.changes.PendingPosts(ctx, schedule, changeBatch)
	if err != nil {
		return "", fmt.Errorf("load pending schedule poster posts: %w", err)
	}

	maps.DeleteFunc(s.changeLoop.judging, func(key judgeKey, _ time.Time) bool {
		return key.channelID == target.ChannelID && !slices.ContainsFunc(pending, func(post posterstore.Post) bool {
			return post.ID == key.postID && post.Status == posterstore.PostUnjudged
		})
	})
	maps.DeleteFunc(s.changeLoop.matches, func(key matchKey, _ matchEntry) bool {
		return key.channelID == target.ChannelID &&
			!slices.ContainsFunc(pending, func(post posterstore.Post) bool {
				return post.Status != posterstore.PostUnjudged && pendingMatchKey(target, &schedule, &post) == key
			})
	})

	return s.processPosts(ctx, target, today, schedule, pending, roster)
}

func (s *Service) processPosts(
	ctx context.Context, target Target, today time.Time, schedule posterstore.PublishedSchedule, pending []posterstore.Post, roster *changeRoster,
) (string, error) {
	for handled := 0; len(pending) > 0 && handled < changeBatch; handled++ {
		post := &pending[0]

		pending = pending[1:]

		outcome, err := s.preparePost(ctx, target, &schedule, post)
		if err != nil {
			return modelStage(pauseDecision, err), err
		}

		if outcome == postStop {
			return "", nil
		}

		if outcome == postNext {
			continue
		}

		if schedule.RowsPending {
			continue
		}

		current, ok, err := s.changes.PublishedRows(ctx, target.ChannelID, today)
		if err != nil {
			return "", fmt.Errorf("reload published schedule rows for changes: %w", err)
		}

		if !ok || current.PosterID != schedule.PosterID || !current.ExtractedAt.Equal(schedule.ExtractedAt) || current.RowsPending {
			return "", nil
		}

		schedule = current

		recorded, applied, err := s.matchOne(ctx, target, &schedule, post, roster)
		if err != nil {
			return modelStage(pauseMatch, err), err
		}

		if !recorded {
			return "", nil
		}

		if applied {
			pending, err = s.changes.PendingPosts(ctx, schedule, changeBatch)
			if err != nil {
				return "", fmt.Errorf("reload pending schedule poster posts: %w", err)
			}

			pending = slices.DeleteFunc(pending, func(next posterstore.Post) bool { return !postedAfter(&next, post) })
		}
	}

	return "", nil
}

func modelStage(stage string, err error) string {
	if errors.Is(err, errChangeServiceFailed) || errors.Is(err, errChangeOutcomeUnknown) {
		return stage
	}

	return ""
}

func postedAfter(post, than *posterstore.Post) bool {
	return post.PostedAt.After(than.PostedAt) || post.PostedAt.Equal(than.PostedAt) && post.ID > than.ID
}

func (s *Service) storePosts(ctx context.Context, target Target, schedule *posterstore.PublishedSchedule, roster *changeRoster) error {
	posts := s.changeLoop.mentionsFor(target.ChannelID)

	var (
		collected collectedPosts
		fetched   bool
	)

	if target.XUserID != "" {
		var err error

		collected, fetched, err = s.fetchPosts(ctx, target, schedule, roster)
		if err != nil {
			return err
		}

		posts = append(collected.posts, posts...)
	}

	var stored int64

	if fetched || len(posts) > 0 {
		var err error

		stored, err = s.ledger.InsertPosts(ctx, schedule.PosterID, posts)
		if err != nil {
			return fmt.Errorf("store schedule poster posts: %w", err)
		}
	}

	if fetched {
		s.changeLoop.stageMentions(target.ChannelID, collected.mentions)

		for i := range schedule.Changes {
			s.changeLoop.promoteMentions(target.ChannelID, schedule.Changes[i].PostID)
		}
	}

	switch {
	case !fetched:
	case collected.reached:
		newest := collected.newest
		if mark := s.changeLoop.collected[target.ChannelID]; mark.posterID == schedule.PosterID {
			newest = later(newest, mark.newest)
		}

		s.changeLoop.collected[target.ChannelID] = collectMark{posterID: schedule.PosterID, newest: newest}
	default:
		s.logger.Warn("Schedule poster posts collection stopped at the page limit",
			slog.String("channel_id", target.ChannelID), slog.Int64("poster_id", schedule.PosterID), slog.Int("pages", maxChangePages))
	}

	if stored > 0 {
		s.logger.Info("Schedule poster posts collected",
			slog.String("channel_id", target.ChannelID), slog.Int64("poster_id", schedule.PosterID), slog.Int64("inserted", stored))
	}

	return nil
}

func (s *Service) fetchPosts(
	ctx context.Context, target Target, schedule *posterstore.PublishedSchedule, roster *changeRoster,
) (collectedPosts, bool, error) {
	collected, err := s.collectPosts(ctx, target, schedule)
	if err != nil {
		if ctx.Err() != nil {
			return collectedPosts{}, false, ctx.Err()
		}

		s.logger.Warn("Schedule poster change detection paused",
			slog.String("stage", pauseCollect), slog.String("channel_id", target.ChannelID), slog.Any("error", err))

		return collectedPosts{}, false, nil
	}

	mentions, err := s.attachStreams(ctx, target, &collected, roster)
	if err != nil {
		return collectedPosts{}, false, err
	}

	collected.mentions = mentions

	return collected, true, nil
}

func (s *Service) preparePost(
	ctx context.Context, target Target, schedule *posterstore.PublishedSchedule, post *posterstore.Post,
) (postOutcome, error) {
	if post.Status == posterstore.PostUnjudged {
		return s.decidePost(ctx, target, schedule, post)
	}

	switch post.Status {
	case posterstore.PostRelevant, posterstore.PostMatched, posterstore.PostMatchFailed:
		s.changeLoop.promoteMentions(target.ChannelID, post.ID)
	case posterstore.PostUnjudged, posterstore.PostNotRelevant, posterstore.PostJudgeFailed, posterstore.PostRevoked:
	}

	return postMatch, nil
}

func (s *Service) decidePost(
	ctx context.Context, target Target, schedule *posterstore.PublishedSchedule, post *posterstore.Post,
) (postOutcome, error) {
	key := judgeKey{channelID: target.ChannelID, postID: post.ID}

	firstTried, ok := s.changeLoop.judging[key]
	if !ok {
		firstTried = s.now()
		s.changeLoop.judging[key] = firstTried
	}

	body, photoURL := splitPostPhoto(post.Body)

	answer, spent, err := s.classifier.classifyPost(ctx, body)
	s.logUsage(schedule.PosterID, stageChangeDecision, spent)

	if ctx.Err() != nil {
		return postStop, ctx.Err()
	}

	var decision posterstore.PostDecision

	if err != nil {
		reason := s.closingReason(err, later(post.CreatedAt, firstTried).Add(changeGiveUpAfter))
		if reason == "" {
			return postStop, err
		}

		s.logPostFailure(post, schedule, posterstore.PostJudgeFailed, reason, err)

		decision = posterstore.PostDecision{Status: posterstore.PostJudgeFailed, Reason: reason}
	} else {
		decision = answer.decision(s.config.Translation.Rows.Decide.ScheduleInfoMin, photoURL != "")
	}

	recorded, err := s.changes.RecordDecision(ctx, target.ChannelID, post.ID, decision)
	if err != nil {
		return postStop, fmt.Errorf("record schedule poster post decision: %w", err)
	}

	delete(s.changeLoop.judging, key)

	if !recorded {
		return postStop, nil
	}

	post.Status = decision.Status
	post.Kind = decision.Kind
	postsTotal.WithLabelValues(string(decision.Status)).Inc()

	s.logger.Info("Schedule poster post judged",
		slog.Int64("post_id", post.ID), slog.Int64("poster_id", schedule.PosterID), slog.String("status", string(decision.Status)),
		slog.Float64("schedule_info", decision.ScheduleInfo), slog.String("kind", decision.Kind), slog.String("reason", decision.Reason))

	if decision.Status == posterstore.PostRelevant {
		s.changeLoop.promoteMentions(target.ChannelID, post.ID)

		return postMatch, nil
	}

	s.changeLoop.discardMentions(target.ChannelID, post.ID)

	return postNext, nil
}

func pendingMatchKey(target Target, schedule *posterstore.PublishedSchedule, post *posterstore.Post) matchKey {
	return matchKey{channelID: target.ChannelID, postID: post.ID, posterID: schedule.PosterID, rowsAt: schedule.ExtractedAt.UnixNano()}
}

func (s *Service) matchOne(
	ctx context.Context, target Target, schedule *posterstore.PublishedSchedule, post *posterstore.Post, roster *changeRoster,
) (recorded, applied bool, err error) {
	prior := priorChanges(schedule.Changes, post)
	key := pendingMatchKey(target, schedule, post)

	entry := s.changeLoop.matches[key]
	if entry.firstTried.IsZero() {
		entry.firstTried = s.now()
	}

	deadline := later(later(post.CreatedAt, schedule.ExtractedAt), entry.firstTried).Add(changeGiveUpAfter)

	if entry.done.progress != matchNone && !samePrior(entry.done.prior, prior) {
		entry.done = matchDone{}
	}

	if entry.done.progress != matchReady {
		entry.done, err = s.computeMatch(ctx, target, schedule, post, prior, roster, deadline, entry.done)
		if err != nil {
			s.changeLoop.matches[key] = entry

			return false, false, err
		}
	}

	done := entry.done
	result := done.result

	recorded, err = s.changes.RecordMatch(ctx, *schedule, *post, result)
	if err != nil && result.Status == posterstore.PostMatched && !s.now().Before(deadline) {
		s.logPostFailure(post, schedule, posterstore.PostMatchFailed, reasonUnavailable, err)

		result = posterstore.MatchResult{Status: posterstore.PostMatchFailed, Reason: reasonUnavailable}
		recorded, err = s.changes.RecordMatch(ctx, *schedule, *post, result)
	}

	if err != nil {
		s.changeLoop.matches[key] = entry

		return false, false, fmt.Errorf("record schedule poster post match: %w", err)
	}

	delete(s.changeLoop.matches, key)

	if recorded {
		postsTotal.WithLabelValues(string(result.Status)).Inc()
	}

	if result.Status == posterstore.PostMatched {
		s.logMatched(post, schedule, recorded, result.Changes, done.report)
	}

	applied = recorded && slices.ContainsFunc(result.Changes, func(change posterstore.Change) bool { return change.Kind.Applied() })

	return recorded, applied, nil
}

func samePrior(kept, prior []posterstore.Change) bool {
	return slices.EqualFunc(kept, prior, func(a, b posterstore.Change) bool {
		a.RecordedAt, b.RecordedAt = time.Time{}, time.Time{}

		return reflect.DeepEqual(a, b)
	})
}

func (s *Service) computeMatch(
	ctx context.Context, target Target, schedule *posterstore.PublishedSchedule, post *posterstore.Post, prior []posterstore.Change,
	roster *changeRoster, deadline time.Time, done matchDone,
) (matchDone, error) {
	members, err := roster.load(ctx, s.members)
	if err != nil {
		return done, fmt.Errorf("load members for schedule poster changes: %w", err)
	}

	budget := changePostBudget

	if _, photoURL := splitPostPhoto(post.Body); photoURL != "" {
		budget = max(changePostBudget, s.config.Translation.Rows.Extract.timeout()+2*time.Minute)
	}

	postCtx, cancel := context.WithTimeout(ctx, budget)
	defer cancel()

	if done.progress == matchNone {
		var changes []posterstore.Change

		changes, err = s.judgeChanges(postCtx, schedule, post, prior, members)
		if err == nil {
			done = matchDone{progress: matchJudged, prior: prior, result: posterstore.MatchResult{Status: posterstore.PostMatched, Changes: changes}}
		}
	}

	if err == nil {
		var finished matchDone

		finished, err = s.finishChanges(postCtx, target, schedule, post, &done, members)
		if err == nil && ctx.Err() == nil {
			return finished, nil
		}
	}

	if ctx.Err() != nil {
		return done, ctx.Err()
	}

	reason := s.closingReason(err, deadline)
	if reason == "" {
		return done, err
	}

	s.logPostFailure(post, schedule, posterstore.PostMatchFailed, reason, err)

	return matchDone{progress: matchReady, prior: prior, result: posterstore.MatchResult{Status: posterstore.PostMatchFailed, Reason: reason}}, nil
}

func (s *Service) judgeChanges(
	ctx context.Context, schedule *posterstore.PublishedSchedule, post *posterstore.Post, prior []posterstore.Change, members []*domain.Member,
) ([]posterstore.Change, error) {
	body, photoURL := splitPostPhoto(post.Body)

	if changes, handled, err := s.judgeWeeklyPoster(ctx, schedule, post, body, photoURL, prior, members); err != nil || handled {
		return changes, err
	}

	textPost := *post

	textPost.Body = body

	prompt := buildMatchPrompt(textPost, schedule.WeekStart, schedule.WeekEnd, matchRows(posterstore.ApplyChanges(schedule.Rows, prior)))

	items, err := s.matchItems(ctx, schedule.PosterID, prompt)
	if err != nil {
		return nil, err
	}

	return judgeItems(textPost, schedule.WeekStart, schedule.WeekEnd, schedule.Rows, prior, items), nil
}

func (s *Service) finishChanges(
	ctx context.Context, target Target, schedule *posterstore.PublishedSchedule, post *posterstore.Post, judged *matchDone, members []*domain.Member,
) (matchDone, error) {
	changes, report, err := s.translateChanges(ctx, target, schedule, post, judged.prior, judged.result.Changes, members)
	if err != nil {
		return matchDone{}, err
	}

	if err := posterstore.ValidateChanges(changes); err != nil {
		return matchDone{}, &postFaultError{reason: reasonInvalidChanges, err: err}
	}

	return matchDone{progress: matchReady, prior: judged.prior, result: posterstore.MatchResult{Status: posterstore.PostMatched, Changes: changes}, report: report}, nil
}

func (s *Service) matchItems(ctx context.Context, posterID int64, prompt string) ([]matchItem, error) {
	var (
		items               []matchItem
		attempts, malformed int
	)

	options := s.retryOptions(posterID, stageChangeMatch)

	options.ShouldRetry = func(err error) bool {
		return !errors.Is(err, errMatchBlocked) && !vertexUnreachable(err) && retryableTranslationError(err)
	}

	err := retry.WithRetry(ctx, options, func(ctx context.Context) error {
		var (
			spent usage
			err   error
		)

		items, spent, err = s.matcher.matchPost(ctx, prompt)
		s.logUsage(posterID, stageChangeMatch, spent)

		attempts++

		if errors.Is(err, errBadAnswer) {
			malformed++
		}

		return err
	})

	switch {
	case err == nil:
		return items, nil
	case ctx.Err() != nil:
		return nil, fmt.Errorf("%w: match post: %w", errChangeOutcomeUnknown, err)
	case errors.Is(err, errMatchBlocked):
		return nil, &postFaultError{reason: reasonBlocked, err: err}
	case errors.Is(err, errBadAnswer) && malformed == attempts:
		return nil, &postFaultError{reason: reasonBadAnswer, err: err}
	case vertexServiceFailure(err):
		return nil, fmt.Errorf("%w: match post: %w", errChangeServiceFailed, err)
	}

	return nil, fmt.Errorf("%w: match post: %w", errChangeOutcomeUnknown, err)
}

func vertexServiceFailure(err error) bool {
	apiErr, ok := errors.AsType[genai.APIError](err)

	return ok && slices.Contains(changeServiceCodes, apiErr.Code) || vertexUnreachable(err)
}

func vertexUnreachable(err error) bool {
	if _, ok := errors.AsType[genai.APIError](err); ok {
		return false
	}

	_, lookup := errors.AsType[*net.DNSError](err)
	opErr, isOp := errors.AsType[*net.OpError](err)
	_, certificate := errors.AsType[*tls.CertificateVerificationError](err)
	_, record := errors.AsType[tls.RecordHeaderError](err)
	_, token := errors.AsType[*auth.Error](err)

	return lookup || isOp && opErr.Op == "dial" || certificate || record || token
}

func (s *Service) closingReason(err error, deadline time.Time) string {
	if fault, ok := errors.AsType[*postFaultError](err); ok {
		return fault.reason
	}

	if errors.Is(err, errChangeServiceFailed) || s.now().Before(deadline) {
		return ""
	}

	return reasonUnavailable
}

func priorChanges(changes []posterstore.Change, post *posterstore.Post) []posterstore.Change {
	var prior []posterstore.Change

	for i := range changes {
		change := &changes[i]
		if change.PostedAt.Before(post.PostedAt) || change.PostedAt.Equal(post.PostedAt) && change.PostID < post.ID {
			prior = append(prior, *change)
		}
	}

	return prior
}

func (s *Service) logPostFailure(
	post *posterstore.Post, schedule *posterstore.PublishedSchedule, status posterstore.PostStatus, reason string, err error,
) {
	s.logger.Warn("Schedule poster post failed",
		slog.Int64("post_id", post.ID), slog.Int64("poster_id", schedule.PosterID), slog.String("status", string(status)),
		slog.String("reason", reason), slog.Any("error", err))
}

func (s *Service) logMatched(
	post *posterstore.Post, schedule *posterstore.PublishedSchedule, recorded bool, changes []posterstore.Change, report translationReport,
) {
	kindCounts := make(map[string]int, len(changes))
	reasonCounts := map[string]int{}
	reasons := 0
	warnings, doubts := 0, 0

	for i := range changes {
		kindCounts[string(changes[i].Kind)]++

		if changes[i].Reason != "" {
			reasons++

			reasonCounts[changes[i].Reason]++
		}

		warnings += len(changes[i].Warnings)

		if changes[i].DoubtKo != "" {
			doubts++
		}
	}

	s.logger.Info("Schedule poster post matched",
		slog.Int64("post_id", post.ID), slog.Int64("poster_id", schedule.PosterID), slog.Bool("recorded", recorded),
		countGroup("kinds", len(changes), kindCounts), countGroup("reasons", reasons, reasonCounts), slog.Int("translated", report.translated),
		slog.Bool("translation_failed", report.failed), slog.Int("warnings", warnings), slog.Int("doubts", doubts))
}

func countGroup(name string, total int, counts map[string]int) slog.Attr {
	attrs := make([]slog.Attr, 0, len(counts)+1)

	attrs = append(attrs, slog.Int("count", total))

	for _, key := range slices.Sorted(maps.Keys(counts)) {
		attrs = append(attrs, slog.Int(key, counts[key]))
	}

	return slog.GroupAttrs(name, attrs...)
}
