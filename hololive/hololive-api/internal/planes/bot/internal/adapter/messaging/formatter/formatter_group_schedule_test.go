package formatter

import (
	"math"
	"strings"
	"testing"
	"time"
	"unicode/utf8"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"

	"github.com/kapu/hololive-shared/pkg/domain"
)

func groupScheduleFixture() GroupSchedule {
	scheduled := time.Date(2026, time.January, 2, 6, 4, 0, 0, time.UTC)

	return GroupSchedule{
		Name: "아소비대",
		Days: 7,
		Members: []MemberStreams{
			{Name: "쿄코", Streams: []*domain.Stream{{ID: "v-kyoko", Title: "쿄코 방송", Status: domain.StreamStatusLive}}},
			{Name: "메라", Streams: []*domain.Stream{{ID: "v-mela", Title: "메라 방송", Status: domain.StreamStatusUpcoming, StartScheduled: &scheduled}}},
		},
		Idle: []string{"아소비"},
	}
}

func TestGroupScheduleHeadsTheGroupAndListsEveryMember(t *testing.T) {
	t.Parallel()

	f := NewResponseFormatter("!", nil)

	richText := f.GroupSchedule(WithReplyFormat(t.Context(), domain.TemplateFormatRichText), groupScheduleFixture(), math.MaxInt)
	require.Equal(t, []string{`📅 **아소비대** 그룹 일정 · 2개 · 7일 이내

**쿄코** · 1개
🔴 **방송 중**
쿄코 방송
https://youtube.com/watch?v=v-kyoko

**메라** · 1개
**01/02 15:04**
메라 방송
https://youtube.com/watch?v=v-mela

예정 없음: 아소비`}, richText)

	plain := f.GroupSchedule(t.Context(), groupScheduleFixture(), math.MaxInt)
	require.Equal(t, []string{"📅 아소비대 그룹 일정 · 2개 · 7일 이내\n\n" +
		"쿄코 · 1개\n1 · 🔴 방송 중\n\u200b쿄코 방송\nhttps://youtube.com/watch?v=v-kyoko\n\n" +
		"메라 · 1개\n1 · 01/02 15:04\n\u200b메라 방송\nhttps://youtube.com/watch?v=v-mela\n\n" +
		"예정 없음: 아소비"}, plain)
}

func TestGroupScheduleSplitsAtMemberBlocksWithinTheLimit(t *testing.T) {
	t.Parallel()

	f := NewResponseFormatter("!", nil, WithSeeMoreFold(true))
	schedule := groupScheduleFixture()

	bundled := f.GroupSchedule(t.Context(), schedule, math.MaxInt)
	require.Len(t, bundled, 1)

	limit := utf8.RuneCountInString(bundled[0]) - 1
	split := f.GroupSchedule(t.Context(), schedule, limit)

	require.Len(t, split, 2)
	assert.True(t, strings.HasPrefix(split[0], "📅 아소비대 그룹 일정"))
	assert.NotContains(t, split[1], "📅")
	assert.Less(t, strings.Index(strings.Join(split, "\n"), "쿄코 · 1개"), strings.Index(strings.Join(split, "\n"), "메라 · 1개"))

	for _, message := range split {
		assert.LessOrEqual(t, utf8.RuneCountInString(message), limit)
	}
}
