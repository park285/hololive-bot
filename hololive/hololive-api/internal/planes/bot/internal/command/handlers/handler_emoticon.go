package handlers

import (
	"context"
	"errors"
	"fmt"
	"log/slog"
	"strings"
	"time"

	"github.com/kapu/hololive-api/internal/planes/bot/internal/bot/orchestration/transport"
	"github.com/kapu/hololive-api/internal/planes/bot/internal/botcommand"
	handlercore "github.com/kapu/hololive-api/internal/planes/bot/internal/command/handlers/handlercore"
	"github.com/kapu/hololive-api/internal/planes/bot/internal/service/emoticon"
	"github.com/kapu/hololive-api/internal/templateview"
)

const maxUnknownQueryRunes = 24

type EmoticonCommand struct {
	handlercore.BaseCommand

	rateLimiter *emoticon.UserRateLimiter
}

func NewEmoticonCommand(deps *handlercore.Dependencies) *EmoticonCommand {
	return &EmoticonCommand{
		BaseCommand: handlercore.NewBaseCommand(deps),
		rateLimiter: emoticon.NewUserRateLimiter(emoticon.DefaultUserRateLimit, emoticon.DefaultUserRateWindow),
	}
}

func (*EmoticonCommand) Name() string {
	return string(botcommand.CommandEmoticon)
}

func (*EmoticonCommand) Description() string {
	return "이모티콘 이미지 전송"
}

func (c *EmoticonCommand) CheckDependencies() error {
	if err := c.EnsureBaseDeps(); err != nil {
		return fmt.Errorf("emoticon dependencies: %w", err)
	}

	if c.Deps().SendImage == nil || c.Deps().Emoticons == nil {
		return errors.New("emoticon command services not configured")
	}

	return nil
}

func (c *EmoticonCommand) Execute(ctx context.Context, cmdCtx *botcommand.CommandContext, params botcommand.EmoticonParams) error {
	if cmdCtx == nil {
		return errors.New("emoticon command context is nil")
	}

	pack := strings.TrimSpace(params.Pack)
	if pack == "" {
		pack = emoticon.PackPackcon
	}

	query := strings.TrimSpace(params.Query)
	subArg := strings.TrimSpace(params.SubArg)

	if emoticon.IsReservedToken(query) {
		return c.replyCatalog(ctx, cmdCtx.Room, pack)
	}

	if subArg != "" && emoticon.IsReservedToken(subArg) {
		return c.replyCategoryKeys(ctx, cmdCtx.Room, pack, query)
	}

	lookup := query

	if subArg != "" {
		lookup = query + " " + subArg
	}

	return c.replyImage(ctx, cmdCtx, pack, lookup)
}

func (c *EmoticonCommand) replyImage(ctx context.Context, cmdCtx *botcommand.CommandContext, pack, query string) error {
	room := cmdCtx.Room

	selected, err := c.Deps().Emoticons.Select(ctx, pack, room, query)
	if err != nil {
		return c.handleSelectError(ctx, room, pack, query, err)
	}

	if allowed, retryAfter := c.rateLimiter.Allow(room, cmdCtx.UserID); !allowed {
		waitSec := max(1, int((retryAfter+time.Second-1)/time.Second))

		return c.replyText(ctx, room, fmt.Sprintf("%s은 1분에 %d장까지 보낼 수 있습니다. (%d초 후 다시 시도해 주세요)", selected.Command, emoticon.DefaultUserRateLimit, waitSec))
	}

	imgCtx := transport.WithImageContentType(ctx, selected.ContentType)
	if err := c.Deps().SendImage(imgCtx, room, selected.Data); err != nil {
		return fmt.Errorf("send emoticon image: %w", err)
	}

	return nil
}

func (c *EmoticonCommand) handleSelectError(ctx context.Context, room, pack, query string, err error) error {
	if ctx.Err() != nil {
		return fmt.Errorf("select emoticon: %w", err)
	}

	switch {
	case errors.Is(err, emoticon.ErrNotFound):
		return c.replyUnknownEntry(ctx, room, pack, query)
	case errors.Is(err, emoticon.ErrPackNotFound):
		c.logWarn(ctx, "emoticon pack not found", slog.String("pack", pack), slog.Any("error", err))

		return c.replyText(ctx, room, "이모티콘 데이터가 아직 준비되지 않았습니다.")
	default:
		c.logError(ctx, "select emoticon failed", slog.String("pack", pack), slog.Any("error", err))

		return c.replyText(ctx, room, "이모티콘을 불러오지 못했습니다.")
	}
}

func (c *EmoticonCommand) replyUnknownEntry(ctx context.Context, room, pack, query string) error {
	safeQuery := sanitizeQueryForReply(query)

	summary, err := c.Deps().Emoticons.Catalog(ctx, pack)
	if err != nil {
		if ctx.Err() != nil {
			return fmt.Errorf("load emoticon catalog: %w", err)
		}

		return c.replyText(ctx, room, fmt.Sprintf("등록되지 않은 키입니다: %s", safeQuery))
	}

	prefix := c.commandPrefix()
	text := fmt.Sprintf(
		"등록되지 않은 %s 키입니다: %s\n카테고리: %s\n전체 목록: %s%s 목록",
		summary.Command,
		safeQuery,
		formatCategoryInlineList(summary.Categories),
		prefix,
		summary.Command,
	)

	return c.replyText(ctx, room, text)
}

func sanitizeQueryForReply(query string) string {
	cleaned := strings.Join(strings.Fields(query), " ")
	runes := []rune(cleaned)

	if len(runes) <= maxUnknownQueryRunes {
		return cleaned
	}

	return string(runes[:maxUnknownQueryRunes]) + "..."
}

func (c *EmoticonCommand) replyCatalog(ctx context.Context, room, pack string) error {
	summary, err := c.Deps().Emoticons.Catalog(ctx, pack)
	if err != nil {
		return c.handleSelectError(ctx, room, pack, "", err)
	}

	return c.replyText(ctx, room, formatCatalogMessage(c.commandPrefix(), summary))
}

func (c *EmoticonCommand) replyCategoryKeys(ctx context.Context, room, pack, categoryQuery string) error {
	cat, found, err := c.Deps().Emoticons.CategoryKeys(ctx, pack, categoryQuery)
	if err != nil {
		return c.handleSelectError(ctx, room, pack, categoryQuery, err)
	}

	if !found {
		return c.replyUnknownEntry(ctx, room, pack, categoryQuery)
	}

	summary, err := c.Deps().Emoticons.Catalog(ctx, pack)
	if err != nil {
		return c.handleSelectError(ctx, room, pack, categoryQuery, err)
	}

	return c.replyText(ctx, room, formatCategoryDetailMessage(c.commandPrefix(), summary.Command, cat))
}

func (c *EmoticonCommand) commandPrefix() string {
	if c.Deps().Formatter != nil {
		return c.Deps().Formatter.Prefix()
	}

	return "!"
}

func (c *EmoticonCommand) replyText(ctx context.Context, room, text string) error {
	if err := c.Deps().SendMessage(ctx, room, text); err != nil {
		return fmt.Errorf("send emoticon message: %w", err)
	}

	return nil
}

func (c *EmoticonCommand) logWarn(ctx context.Context, msg string, attrs ...any) {
	if c.Deps().Logger == nil {
		return
	}

	c.Deps().Logger.WarnContext(ctx, msg, attrs...)
}

func (c *EmoticonCommand) logError(ctx context.Context, msg string, attrs ...any) {
	if c.Deps().Logger == nil {
		return
	}

	c.Deps().Logger.ErrorContext(ctx, msg, attrs...)
}

func formatCatalogMessage(prefix string, summary emoticon.CatalogSummary) string {
	var b strings.Builder

	fmt.Fprintf(&b, "%s 목록 (총 %d장 · %d개 키)\n", summary.Command, summary.TotalCount, summary.KeyCount)
	fmt.Fprintf(&b, "사용법: %s%s / %s%s <카테고리|키> / %s%s <카테고리> 목록\n", prefix, summary.Command, prefix, summary.Command, prefix, summary.Command)
	fmt.Fprintf(&b, "카테고리: %s", formatCategoryInlineList(summary.Categories))

	for _, cat := range summary.Categories {
		b.WriteString("\n\n")
		fmt.Fprintf(&b, "[%s] (%d장)\n", formatCategoryHeading(cat), cat.ImageCount)
		b.WriteString(formatKeyInlineList(cat.Keys))
	}

	return templateview.FoldForSeeMore(b.String())
}

func formatCategoryDetailMessage(prefix, command string, cat emoticon.CategorySummary) string {
	var b strings.Builder

	fmt.Fprintf(&b, "%s [%s] (%d장)\n", command, formatCategoryHeading(cat), cat.ImageCount)
	fmt.Fprintf(&b, "랜덤: %s%s %s\n", prefix, command, cat.Name)
	b.WriteString("키: ")
	b.WriteString(formatKeyInlineList(cat.Keys))

	return b.String()
}

func formatCategoryHeading(cat emoticon.CategorySummary) string {
	if len(cat.Aliases) == 0 {
		return cat.Name
	}

	return cat.Name + " · " + strings.Join(cat.Aliases, ", ")
}

func formatCategoryInlineList(categories []emoticon.CategorySummary) string {
	parts := make([]string, 0, len(categories))
	for _, cat := range categories {
		label := cat.Name
		if len(cat.Aliases) > 0 {
			label += "/" + strings.Join(cat.Aliases, "/")
		}

		parts = append(parts, fmt.Sprintf("%s(%d)", label, cat.ImageCount))
	}

	return strings.Join(parts, ", ")
}

func formatKeyInlineList(keys []emoticon.KeySummary) string {
	parts := make([]string, 0, len(keys))
	for _, key := range keys {
		if key.Count > 1 {
			parts = append(parts, fmt.Sprintf("%s(%d)", key.Key, key.Count))

			continue
		}

		parts = append(parts, key.Key)
	}

	return strings.Join(parts, ", ")
}
