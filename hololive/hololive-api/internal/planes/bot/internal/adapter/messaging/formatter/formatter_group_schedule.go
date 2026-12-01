package formatter

import (
	"context"
	"fmt"
	"slices"
	"strings"
	"unicode/utf8"

	"github.com/kapu/hololive-api/internal/templateview"
	"github.com/kapu/hololive-shared/pkg/domain"
	"github.com/kapu/hololive-shared/pkg/kakaotext"
)

type MemberStreams struct {
	Name    string
	Streams []*domain.Stream
}

type GroupSchedule struct {
	Name    string
	Days    int
	Members []MemberStreams
	Idle    []string
}

type groupScheduleBlock struct {
	text  string
	items int
}

func (f *ResponseFormatter) GroupSchedule(ctx context.Context, schedule GroupSchedule, maxChars int) []string {
	richText := replyFormat(ctx) == domain.TemplateFormatRichText
	blocks := make([]groupScheduleBlock, 0, len(schedule.Members)+1)
	total := 0

	for i := range schedule.Members {
		member := &schedule.Members[i]
		entries := f.scheduleEntryViews(ctx, member.Streams)

		total += len(member.Streams)

		blocks = append(blocks, groupScheduleBlock{text: groupScheduleMemberBlock(richText, member.Name, len(member.Streams), entries), items: len(entries)})
	}

	if len(schedule.Idle) > 0 {
		blocks = append(blocks, groupScheduleBlock{text: "예정 없음: " + broadcastHistoryDisplayLine(strings.Join(schedule.Idle, ", "))})
	}

	return f.splitGroupSchedule(groupScheduleHeading(richText, schedule.Name, total, schedule.Days), blocks, maxChars)
}

func (f *ResponseFormatter) splitGroupSchedule(heading string, blocks []groupScheduleBlock, maxChars int) []string {
	var (
		messages []string
		items    int
		hasBlock bool
	)

	parts := append(make([]string, 0, len(blocks)+1), heading)

	for _, block := range blocks {
		if hasBlock && utf8.RuneCountInString(f.groupScheduleMessage(append(slices.Clip(parts), block.text), items+block.items)) > maxChars {
			messages = append(messages, f.groupScheduleMessage(parts, items))
			parts, items = parts[:0], 0
		}

		parts = append(parts, block.text)

		items += block.items

		hasBlock = true
	}

	return append(messages, f.groupScheduleMessage(parts, items))
}

func (f *ResponseFormatter) groupScheduleMessage(parts []string, items int) string {
	return f.foldSeeMore(strings.Join(parts, "\n\n"), templateview.ShouldFoldItems(items))
}

func groupScheduleHeading(richText bool, name string, total, days int) string {
	name = broadcastHistoryDisplayLine(name)

	if richText {
		name = "**" + name + "**"
	}

	return fmt.Sprintf("📅 %s 그룹 일정 · %d개 · %d일 이내", name, total, days)
}

func groupScheduleMemberBlock(richText bool, name string, count int, entries []scheduleEntryView) string {
	var b strings.Builder

	name = broadcastHistoryDisplayLine(name)

	if richText {
		name = "**" + name + "**"
	}

	fmt.Fprintf(&b, "%s · %d개\n", name, count)

	if count > len(entries) {
		fmt.Fprintf(&b, "전체 %d개 중 %d개 표시\n", count, len(entries))
	}

	for i := range entries {
		if i > 0 {
			b.WriteString("──────────\n")
		}

		writeGroupScheduleEntry(&b, richText, i+1, &entries[i])
	}

	return strings.TrimRight(b.String(), "\n")
}

func writeGroupScheduleEntry(b *strings.Builder, richText bool, index int, entry *scheduleEntryView) {
	switch {
	case richText && entry.IsLive:
		b.WriteString("🔴 **방송 중**\n")
	case richText:
		fmt.Fprintf(b, "**%s**\n", kakaotext.MarkdownLiteral(entry.TimeInfo))
	case entry.IsLive:
		fmt.Fprintf(b, "%d · 🔴 방송 중\n", index)
	default:
		fmt.Fprintf(b, "%d · %s\n", index, kakaotext.MarkdownLiteral(entry.TimeInfo))
	}

	if title := displayTitle(entry.Title); title != "" {
		if !richText {
			b.WriteString(kakaotext.ZeroWidthSpace)
		}

		fmt.Fprintf(b, "%s\n", title)
	}

	if entry.CollabMembers != "" {
		fmt.Fprintf(b, "콜라보: %s\n", broadcastHistoryDisplayLine(entry.CollabMembers))
	}

	if entry.URL != "" {
		fmt.Fprintf(b, "%s\n", entry.URL)
	}
}
