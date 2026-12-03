package scheduleposter

import (
	"cmp"
	"context"
	"errors"
	"fmt"
	"log/slog"
	"slices"
	"strconv"
	"strings"
	"time"
	"unicode"
	"unicode/utf8"

	posterstore "github.com/kapu/hololive-api/internal/service/scheduleposter"
	"github.com/kapu/hololive-shared/pkg/domain"
)

const (
	maxChangePages      = 10
	maxAuthorNameRunes  = 60
	maxPostVideos       = 3
	maxStreamTitleRunes = 200
	maxStreamCast       = 8
	quoteHead           = "\n\nQuoted post by "
	entryHead           = "Official schedule entry (this streamer is "
)

type collectedPosts struct {
	posts    []posterstore.Post
	videos   map[int64][]string
	mentions map[int64][]guestMention
	author   string
	seen     map[int64]bool
	newest   time.Time
	reached  bool
}

type collectMark struct {
	posterID int64
	newest   time.Time
}

func (s *Service) collectPosts(ctx context.Context, target Target, schedule *posterstore.PublishedSchedule) (collectedPosts, error) {
	floor := later(schedule.PostedAt, weekStartJST(schedule.WeekStart))

	if mark, ok := s.changeLoop.collected[target.ChannelID]; ok && mark.posterID == schedule.PosterID {
		floor = later(floor, mark.newest)
	}

	collected := collectedPosts{seen: map[int64]bool{}, videos: map[int64][]string{}}
	cursor := ""

	for range maxChangePages {
		page, err := s.sources.statuses(ctx, target.XUserID, cursor)
		if err != nil {
			return collectedPosts{}, err
		}

		last := collected.take(&page, target, schedule)

		if len(page.Results) == 0 || page.Cursor.Bottom == "" || !last.IsZero() && !last.After(floor) {
			collected.reached = true

			return collected, nil
		}

		cursor = page.Cursor.Bottom
	}

	return collected, nil
}

func (c *collectedPosts) take(page *statusPage, target Target, schedule *posterstore.PublishedSchedule) time.Time {
	weekStart := weekStartJST(schedule.WeekStart)

	var last time.Time

	for i := range page.Results {
		item := &page.Results[i]
		if item.Author.ID != target.XUserID || !item.original() {
			continue
		}

		postedAt := time.Unix(item.CreatedTimestamp, 0)

		last, c.newest = postedAt, later(c.newest, postedAt)

		if !postedAt.After(schedule.PostedAt) || postedAt.Before(weekStart) {
			continue
		}

		id, err := strconv.ParseInt(item.ID, 10, 64)
		if err != nil || id <= 0 || c.seen[id] {
			continue
		}

		body := postBody(item.Text)
		if strings.TrimSpace(body) == "" {
			continue
		}

		texts := []string{item.Text}

		if quote, ok := item.quoted(); ok {
			body = withQuote(body, &quote)
			texts = append(texts, quote.Text)
		}

		if photo, ok := item.firstPhoto(); ok && posterTextPattern.MatchString(item.Text) {
			if host, ok := httpsHost(photo); ok && host == imageHost {
				body = withPhoto(body, photo)
			}
		}

		c.seen[id] = true
		c.posts = append(c.posts, posterstore.Post{ID: id, PostedAt: postedAt, Body: body})
		c.videos[id] = linkedVideos(texts...)
		c.author = cmp.Or(c.author, displayName(item.Author.Name))
	}

	return last
}

func weekStartJST(weekStart time.Time) time.Time {
	return time.Date(weekStart.Year(), weekStart.Month(), weekStart.Day(), 0, 0, 0, 0, jst)
}

func postBody(text string) string {
	return cleanPostText(text, posterstore.MaxPostChars)
}

func cleanPostText(text string, limit int) string {
	text = strings.Map(func(r rune) rune {
		if r != '\n' && r != '\r' && unicode.IsControl(r) {
			return ' '
		}

		return r
	}, strings.ToValidUTF8(text, ""))

	if utf8.RuneCountInString(text) <= limit {
		return text
	}

	return string([]rune(text)[:limit])
}

func displayName(name string) string {
	return strings.Join(strings.Fields(cleanPostText(name, maxAuthorNameRunes)), " ")
}

func withQuote(body string, quote *quotedStatus) string {
	header := quoteHead + displayName(quote.Author.Name) + " at " + time.Unix(quote.CreatedTimestamp, 0).In(jst).Format(matchClockLayout) + " JST:\n"

	room := posterstore.MaxPostChars - utf8.RuneCountInString(body) - utf8.RuneCountInString(header)
	if room <= 0 {
		return body
	}

	return body + header + cleanPostText(quote.Text, room)
}

func withPhoto(body, photo string) string {
	line := posterstore.AttachedPhotoHead + cleanPostText(photo, posterstore.MaxPostChars)
	if utf8.RuneCountInString(body)+utf8.RuneCountInString(line) > posterstore.MaxPostChars {
		return body
	}

	return body + line
}

func splitPostPhoto(body string) (string, string) {
	text, photo := posterstore.SplitAttachedPhoto(body)
	if photo == "" {
		return body, ""
	}

	if host, ok := httpsHost(photo); !ok || host != imageHost {
		return body, ""
	}

	return text, photo
}

func (s *Service) judgeWeeklyPoster(
	ctx context.Context, schedule *posterstore.PublishedSchedule, post *posterstore.Post, body, photoURL string,
	prior []posterstore.Change, members []*domain.Member,
) ([]posterstore.Change, bool, error) {
	if photoURL == "" || s.judge == nil || s.rowModel == nil || s.sources == nil {
		return nil, false, nil
	}

	posterBlock, sameWeek, err := s.extractChangePosterBlock(ctx, schedule, post, photoURL, members)
	if err != nil {
		return nil, false, err
	}

	if !sameWeek {
		return nil, post.Kind == postKindWeekly, nil
	}

	if posterBlock == "" {
		return nil, true, nil
	}

	prompt := buildPosterMatchPrompt(*post, body, posterBlock, schedule.WeekStart, schedule.WeekEnd,
		matchRows(posterstore.ApplyChanges(schedule.Rows, prior)))

	items, err := s.matchItems(ctx, schedule.PosterID, prompt)
	if err != nil {
		return nil, false, err
	}

	judgePost := *post

	judgePost.Body = posterJudgeBody(body, posterBlock)

	return judgeItems(judgePost, schedule.WeekStart, schedule.WeekEnd, schedule.Rows, prior, items), true, nil
}

func (s *Service) extractChangePosterBlock(
	ctx context.Context, schedule *posterstore.PublishedSchedule, post *posterstore.Post, photoURL string, members []*domain.Member,
) (string, bool, error) {
	original, err := s.sources.image(ctx, photoURL)
	if err != nil {
		return "", false, fmt.Errorf("%w: fetch weekly poster photo: %w", errChangeOutcomeUnknown, err)
	}

	scores, spent, err := s.judge.judge(ctx, original)
	s.logUsage(schedule.PosterID, stageDecision, spent)

	if err != nil {
		return "", false, mapPosterReviewError("judge weekly poster photo", err)
	}

	if scores.lowest() < confirmFrom {
		return "", false, nil
	}

	period, spent, err := s.judge.readPeriod(ctx, original)
	s.logUsage(schedule.PosterID, stagePeriod, spent)

	if err != nil {
		return "", false, mapPosterReviewError("read weekly poster period", err)
	}

	if !matchesWeekPeriod(period, postedDate(post.PostedAt), schedule.WeekStart, schedule.WeekEnd) {
		return "", false, nil
	}

	extracted, _, err := s.extractPosterRows(
		ctx, schedule.PosterID, original, buildExtractPrompt(schedule.WeekStart, schedule.WeekEnd, nameTableMembers(members)),
	)
	if errors.Is(err, errUnsupportedZone) {
		s.logger.Info("Schedule poster weekly diff skipped",
			slog.Int64("post_id", post.ID), slog.Int64("poster_id", schedule.PosterID), slog.String("reason", reasonUnsupportedZone))

		return "", true, nil
	}

	if err != nil {
		if vertexServiceFailure(err) {
			return "", false, fmt.Errorf("%w: extract weekly poster rows: %w", errChangeServiceFailed, err)
		}

		return "", false, fmt.Errorf("%w: extract weekly poster rows: %w", errChangeOutcomeUnknown, err)
	}

	if slices.ContainsFunc(extracted, func(row extractedRow) bool { return zoneKey(row.TZ) != jstZoneKey }) {
		s.logger.Info("Schedule poster weekly diff skipped",
			slog.Int64("post_id", post.ID), slog.Int64("poster_id", schedule.PosterID), slog.String("reason", reasonUnsupportedZone))

		return "", true, nil
	}

	block := formatExtractedPosterRows(
		extracted, schedule.WeekStart, schedule.WeekEnd, later(postedDate(post.PostedAt), schedule.WeekStart), post.PostedAt.In(jst).Format(matchClockLayout),
	)

	return block, true, nil
}

func matchesWeekPeriod(period printedPeriod, posted, weekStart, weekEnd time.Time) bool {
	start, end, err := period.week(posted)

	return err == nil && start.Equal(weekStart) && end.Equal(weekEnd)
}

func mapPosterReviewError(action string, err error) error {
	switch {
	case errors.Is(err, errReviewUnavailable):
		return fmt.Errorf("%w: %s: %w", errChangeServiceFailed, action, err)
	case errors.Is(err, errUnjudgeable):
		return &postFaultError{reason: reasonBadAnswer, err: err}
	default:
		return fmt.Errorf("%w: %s: %w", errChangeOutcomeUnknown, action, err)
	}
}
