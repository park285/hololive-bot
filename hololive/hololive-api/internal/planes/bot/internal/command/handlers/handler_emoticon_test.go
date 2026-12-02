package handlers

import (
	"context"
	"errors"
	"log/slog"
	"strings"
	"testing"

	"github.com/kapu/hololive-api/internal/planes/bot/internal/bot/orchestration/transport"
	"github.com/kapu/hololive-api/internal/planes/bot/internal/botcommand"
	handlercore "github.com/kapu/hololive-api/internal/planes/bot/internal/command/handlers/handlercore"
	"github.com/kapu/hololive-api/internal/planes/bot/internal/service/emoticon"
	"github.com/kapu/hololive-shared/pkg/kakaotext"
)

const testEmoticonRoom = "room-a"

type stubEmoticonService struct {
	selectFn       func(ctx context.Context, pack, room, query string) (emoticon.SelectedImage, error)
	catalogFn      func(ctx context.Context, pack string) (emoticon.CatalogSummary, error)
	categoryKeysFn func(ctx context.Context, pack, categoryQuery string) (emoticon.CategorySummary, bool, error)
}

func (s *stubEmoticonService) Select(ctx context.Context, pack, room, query string) (emoticon.SelectedImage, error) {
	return s.selectFn(ctx, pack, room, query)
}

func (s *stubEmoticonService) Catalog(ctx context.Context, pack string) (emoticon.CatalogSummary, error) {
	return s.catalogFn(ctx, pack)
}

func (s *stubEmoticonService) CategoryKeys(ctx context.Context, pack, categoryQuery string) (emoticon.CategorySummary, bool, error) {
	return s.categoryKeysFn(ctx, pack, categoryQuery)
}

func sampleEmoticonSummary() emoticon.CatalogSummary {
	return emoticon.CatalogSummary{
		Pack:       emoticon.PackPackcon,
		Command:    "팩콘",
		TotalCount: 4,
		KeyCount:   3,
		Categories: []emoticon.CategorySummary{
			{
				Name:       "욕설",
				Aliases:    []string{"욕"},
				ImageCount: 3,
				Keys: []emoticon.KeySummary{
					{Key: "썰스", Count: 2},
					{Key: "vb", Count: 1},
				},
			},
			{
				Name:       "협박",
				ImageCount: 1,
				Keys: []emoticon.KeySummary{
					{Key: "죽어", Count: 1},
				},
			},
		},
	}
}

func TestEmoticonCommand_ExecuteSendsImageWithContentType(t *testing.T) {
	var (
		gotRoom        string
		gotBytes       []byte
		gotContentType string
		gotQuery       string
	)

	svc := &stubEmoticonService{
		selectFn: func(_ context.Context, _, _, query string) (emoticon.SelectedImage, error) {
			gotQuery = query

			return emoticon.SelectedImage{
				Pack:        emoticon.PackPackcon,
				Command:     "팩콘",
				Category:    "욕설",
				Key:         "썰스",
				ContentType: "image/jpeg",
				Data:        []byte{0xff, 0xd8, 0xff, 0xd9},
			}, nil
		},
		catalogFn: func(context.Context, string) (emoticon.CatalogSummary, error) {
			return sampleEmoticonSummary(), nil
		},
		categoryKeysFn: func(context.Context, string, string) (emoticon.CategorySummary, bool, error) {
			return emoticon.CategorySummary{}, false, nil
		},
	}

	cmd := NewEmoticonCommand(&handlercore.Dependencies{
		Logger:      slog.New(slog.DiscardHandler),
		Emoticons:   svc,
		SendMessage: func(context.Context, string, string) error { return nil },
		SendError:   func(context.Context, string, string) error { return nil },
		SendImage: func(ctx context.Context, room string, data []byte) error {
			gotRoom = room
			gotBytes = data
			gotContentType, _ = transport.ImageContentTypeFromContext(ctx)

			return nil
		},
	})

	if err := cmd.CheckDependencies(); err != nil {
		t.Fatalf("CheckDependencies() error = %v", err)
	}

	err := cmd.Execute(t.Context(), &botcommand.CommandContext{Room: testEmoticonRoom}, botcommand.EmoticonParams{
		Pack:  emoticon.PackPackcon,
		Query: "썰스",
	})
	if err != nil {
		t.Fatalf("Execute() error = %v", err)
	}

	if gotRoom != testEmoticonRoom || gotQuery != "썰스" || gotContentType != "image/jpeg" || len(gotBytes) != 4 {
		t.Fatalf("unexpected send image result: room=%q query=%q ct=%q len=%d", gotRoom, gotQuery, gotContentType, len(gotBytes))
	}
}

func TestEmoticonCommand_ExecuteListsCatalogAndCategory(t *testing.T) {
	var sent []string

	summary := sampleEmoticonSummary()
	svc := &stubEmoticonService{
		selectFn: func(context.Context, string, string, string) (emoticon.SelectedImage, error) {
			return emoticon.SelectedImage{}, emoticon.ErrNotFound
		},
		catalogFn: func(context.Context, string) (emoticon.CatalogSummary, error) {
			return summary, nil
		},
		categoryKeysFn: func(_ context.Context, _, categoryQuery string) (emoticon.CategorySummary, bool, error) {
			if categoryQuery == "욕" {
				return summary.Categories[0], true, nil
			}

			return emoticon.CategorySummary{}, false, nil
		},
	}

	cmd := NewEmoticonCommand(&handlercore.Dependencies{
		Logger:    slog.New(slog.DiscardHandler),
		Emoticons: svc,
		SendMessage: func(_ context.Context, _, message string) error {
			sent = append(sent, message)

			return nil
		},
		SendImage: func(context.Context, string, []byte) error { return nil },
	})

	if err := cmd.Execute(t.Context(), &botcommand.CommandContext{Room: testEmoticonRoom}, botcommand.EmoticonParams{
		Pack:  emoticon.PackPackcon,
		Query: "목록",
	}); err != nil {
		t.Fatalf("Execute(목록) error = %v", err)
	}

	if len(sent) != 1 || !strings.Contains(sent[0], "팩콘 목록 (총 4장 · 3개 키)") || !strings.Contains(sent[0], kakaotext.ZeroWidthSpace) || !strings.Contains(sent[0], "썰스(2)") {
		t.Fatalf("unexpected catalog output: %q", sent)
	}

	if err := cmd.Execute(t.Context(), &botcommand.CommandContext{Room: testEmoticonRoom}, botcommand.EmoticonParams{
		Pack:   emoticon.PackPackcon,
		Query:  "욕",
		SubArg: "목록",
	}); err != nil {
		t.Fatalf("Execute(욕 목록) error = %v", err)
	}

	if len(sent) != 2 || !strings.Contains(sent[1], "팩콘 [욕설 · 욕] (3장)") || !strings.Contains(sent[1], "썰스(2), vb") {
		t.Fatalf("unexpected category output: %q", sent[1])
	}
}

func TestEmoticonCommand_ExecuteHandlesNotFoundAndMissingPack(t *testing.T) {
	var sent []string

	summary := sampleEmoticonSummary()
	selectErr := emoticon.ErrNotFound
	svc := &stubEmoticonService{
		selectFn: func(context.Context, string, string, string) (emoticon.SelectedImage, error) {
			return emoticon.SelectedImage{}, selectErr
		},
		catalogFn: func(context.Context, string) (emoticon.CatalogSummary, error) {
			return summary, nil
		},
		categoryKeysFn: func(context.Context, string, string) (emoticon.CategorySummary, bool, error) {
			return emoticon.CategorySummary{}, false, nil
		},
	}

	cmd := NewEmoticonCommand(&handlercore.Dependencies{
		Logger:    slog.New(slog.DiscardHandler),
		Emoticons: svc,
		SendMessage: func(_ context.Context, _, message string) error {
			sent = append(sent, message)

			return nil
		},
		SendImage: func(context.Context, string, []byte) error { return nil },
	})

	if err := cmd.Execute(t.Context(), &botcommand.CommandContext{Room: testEmoticonRoom}, botcommand.EmoticonParams{
		Pack:  emoticon.PackPackcon,
		Query: "없는키",
	}); err != nil {
		t.Fatalf("Execute(없는키) error = %v", err)
	}

	if len(sent) != 1 || !strings.Contains(sent[0], "등록되지 않은 팩콘 키입니다: 없는키") || !strings.Contains(sent[0], "!팩콘 목록") {
		t.Fatalf("unexpected not-found output: %q", sent)
	}

	selectErr = emoticon.ErrPackNotFound

	if err := cmd.Execute(t.Context(), &botcommand.CommandContext{Room: testEmoticonRoom}, botcommand.EmoticonParams{
		Pack: emoticon.PackPackcon,
	}); err != nil {
		t.Fatalf("Execute(missing pack) error = %v", err)
	}

	if len(sent) != 2 || !strings.Contains(sent[1], "아직 준비되지 않았습니다") {
		t.Fatalf("unexpected missing-pack output: %q", sent[1])
	}

	selectErr = errors.New("broken manifest")

	if err := cmd.Execute(t.Context(), &botcommand.CommandContext{Room: testEmoticonRoom}, botcommand.EmoticonParams{
		Pack: emoticon.PackPackcon,
	}); err != nil {
		t.Fatalf("Execute(broken manifest) error = %v", err)
	}

	if len(sent) != 3 || !strings.Contains(sent[2], "불러오지 못했습니다") {
		t.Fatalf("unexpected broken-manifest output: %q", sent[2])
	}
}

func TestEmoticonCommand_PropagatesCanceledContextAndTruncatesUnknownQuery(t *testing.T) {
	var sent []string

	summary := sampleEmoticonSummary()
	svc := &stubEmoticonService{
		selectFn: func(ctx context.Context, _, _, _ string) (emoticon.SelectedImage, error) {
			if ctx.Err() != nil {
				return emoticon.SelectedImage{}, ctx.Err()
			}

			return emoticon.SelectedImage{}, emoticon.ErrNotFound
		},
		catalogFn: func(context.Context, string) (emoticon.CatalogSummary, error) {
			return summary, nil
		},
		categoryKeysFn: func(context.Context, string, string) (emoticon.CategorySummary, bool, error) {
			return emoticon.CategorySummary{}, false, nil
		},
	}

	cmd := NewEmoticonCommand(&handlercore.Dependencies{
		Logger:    slog.New(slog.DiscardHandler),
		Emoticons: svc,
		SendMessage: func(_ context.Context, _, message string) error {
			sent = append(sent, message)

			return nil
		},
		SendError: func(context.Context, string, string) error { return nil },
		SendImage: func(context.Context, string, []byte) error { return nil },
	})

	canceledCtx, cancel := context.WithCancel(t.Context())
	cancel()

	err := cmd.Execute(canceledCtx, &botcommand.CommandContext{Room: testEmoticonRoom}, botcommand.EmoticonParams{
		Pack: emoticon.PackPackcon,
	})
	if !errors.Is(err, context.Canceled) {
		t.Fatalf("Execute(canceled) error = %v, want context.Canceled", err)
	}

	if len(sent) != 0 {
		t.Fatalf("expected no message on canceled context, got %v", sent)
	}

	longQuery := strings.Repeat("가", 40) + "\n줄바꿈"

	if execErr := cmd.Execute(t.Context(), &botcommand.CommandContext{Room: testEmoticonRoom}, botcommand.EmoticonParams{
		Pack:  emoticon.PackPackcon,
		Query: longQuery,
	}); execErr != nil {
		t.Fatalf("Execute(longQuery) error = %v", execErr)
	}

	if len(sent) != 1 || strings.Contains(sent[0], "줄바꿈") || !strings.Contains(sent[0], strings.Repeat("가", 24)+"...") {
		t.Fatalf("unexpected truncated unknown query reply: %q", sent)
	}
}

func newRateLimitTestEmoticonCommand(sentMessages *[]string, sentImages *int) *EmoticonCommand {
	summary := sampleEmoticonSummary()
	svc := &stubEmoticonService{
		selectFn: func(_ context.Context, _, _, query string) (emoticon.SelectedImage, error) {
			if query == "없는키" {
				return emoticon.SelectedImage{}, emoticon.ErrNotFound
			}

			return emoticon.SelectedImage{
				Pack:        emoticon.PackPackcon,
				Command:     "팩콘",
				Category:    "욕설",
				Key:         "썰스",
				ContentType: "image/jpeg",
				Data:        []byte{0xff, 0xd8, 0xff, 0xd9},
			}, nil
		},
		catalogFn: func(context.Context, string) (emoticon.CatalogSummary, error) {
			return summary, nil
		},
		categoryKeysFn: func(context.Context, string, string) (emoticon.CategorySummary, bool, error) {
			return emoticon.CategorySummary{}, false, nil
		},
	}

	return NewEmoticonCommand(&handlercore.Dependencies{
		Logger:    slog.New(slog.DiscardHandler),
		Emoticons: svc,
		SendMessage: func(_ context.Context, _, message string) error {
			*sentMessages = append(*sentMessages, message)

			return nil
		},
		SendError: func(context.Context, string, string) error { return nil },
		SendImage: func(context.Context, string, []byte) error {
			*sentImages++

			return nil
		},
	})
}

func TestEmoticonCommand_RateLimitsPerUserImageSendsOnly(t *testing.T) {
	var (
		sentMessages []string
		sentImages   int
	)

	cmd := newRateLimitTestEmoticonCommand(&sentMessages, &sentImages)
	user1 := &botcommand.CommandContext{Room: testEmoticonRoom, UserID: "u-1"}
	user2 := &botcommand.CommandContext{Room: testEmoticonRoom, UserID: "u-2"}

	for _, query := range []string{"목록", "없는키", "썰스", "썰스", "썰스"} {
		if err := cmd.Execute(t.Context(), user1, botcommand.EmoticonParams{Pack: emoticon.PackPackcon, Query: query}); err != nil {
			t.Fatalf("Execute(u-1 %q) error = %v", query, err)
		}
	}

	if sentImages != 2 {
		t.Fatalf("u-1 sentImages = %d, want 2", sentImages)
	}

	if len(sentMessages) == 0 {
		t.Fatal("expected rate limit message")
	}

	lastMsg := sentMessages[len(sentMessages)-1]
	if !strings.Contains(lastMsg, "1분에 2장까지 보낼 수 있습니다") {
		t.Fatalf("unexpected rate limit message: %q", lastMsg)
	}

	if err := cmd.Execute(t.Context(), user2, botcommand.EmoticonParams{Pack: emoticon.PackPackcon, Query: "썰스"}); err != nil {
		t.Fatalf("Execute(u-2) error = %v", err)
	}

	if sentImages != 3 {
		t.Fatalf("different user should not be blocked, got sentImages=%d", sentImages)
	}
}
