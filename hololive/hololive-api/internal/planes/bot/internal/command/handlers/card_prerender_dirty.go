package handlers

import (
	"cmp"
	"slices"
	"time"

	"github.com/kapu/hololive-shared/pkg/domain"
	"github.com/kapu/hololive-shared/pkg/timeutil"
)

type CalendarMonth struct {
	Year  int
	Month int
}

type prerenderDirtySet struct {
	fullCalendar    bool
	fullSchedule    bool
	calendarMonths  map[CalendarMonth]struct{}
	scheduleMembers map[int]struct{}
	scheduleChans   map[string]struct{}
	profileMembers  map[int]struct{}
	profileChans    map[string]struct{}
}

func (d *prerenderDirtySet) empty() bool {
	return !d.fullCalendar &&
		!d.fullSchedule &&
		len(d.calendarMonths) == 0 &&
		len(d.scheduleMembers) == 0 &&
		len(d.scheduleChans) == 0 &&
		len(d.profileMembers) == 0 &&
		len(d.profileChans) == 0
}

func (d *prerenderDirtySet) needsMembers() bool {
	return d.fullSchedule ||
		len(d.scheduleMembers) > 0 ||
		len(d.scheduleChans) > 0 ||
		len(d.profileMembers) > 0 ||
		len(d.profileChans) > 0
}

func (d *prerenderDirtySet) hasProfileDirty() bool {
	return len(d.profileMembers) > 0 || len(d.profileChans) > 0
}

func (d *prerenderDirtySet) mergeMemberWork(other *prerenderDirtySet) {
	if other.fullSchedule {
		d.fullSchedule = true
	}

	d.scheduleMembers = mergeIntSet(d.scheduleMembers, other.scheduleMembers)
	d.scheduleChans = mergeStringSet(d.scheduleChans, other.scheduleChans)
	d.profileMembers = mergeIntSet(d.profileMembers, other.profileMembers)
	d.profileChans = mergeStringSet(d.profileChans, other.profileChans)
}

func mergeIntSet(dst, src map[int]struct{}) map[int]struct{} {
	if len(src) == 0 {
		return dst
	}

	if dst == nil {
		dst = make(map[int]struct{}, len(src))
	}

	for k := range src {
		dst[k] = struct{}{}
	}

	return dst
}

func mergeStringSet(dst, src map[string]struct{}) map[string]struct{} {
	if len(src) == 0 {
		return dst
	}

	if dst == nil {
		dst = make(map[string]struct{}, len(src))
	}

	for k := range src {
		dst[k] = struct{}{}
	}

	return dst
}

func nonEmptyStrings(values []string) []string {
	out := make([]string, 0, len(values))

	for _, value := range values {
		if value != "" {
			out = append(out, value)
		}
	}

	return out
}

func adjacentCalendarMonths(now time.Time) []CalendarMonth {
	nowKST := timeutil.ToKST(now)
	baseMonth := time.Date(nowKST.Year(), nowKST.Month(), 1, 0, 0, 0, 0, nowKST.Location())
	months := make([]CalendarMonth, 0, len(calendarPrerenderMonthOffsets))

	for _, offset := range calendarPrerenderMonthOffsets {
		target := baseMonth.AddDate(0, offset, 0)

		months = append(months, CalendarMonth{
			Year:  target.Year(),
			Month: int(target.Month()),
		})
	}

	return months
}

func resolveDirtyCalendarMonths(batch *prerenderDirtySet, adjacent []CalendarMonth, profileMonths map[CalendarMonth]struct{}) ([]CalendarMonth, string) {
	if batch.fullCalendar {
		return adjacent, "full"
	}

	total := len(batch.calendarMonths) + len(profileMonths)
	if total == 0 {
		return nil, "dirty"
	}

	merged := make(map[CalendarMonth]struct{}, total)

	for m := range batch.calendarMonths {
		merged[m] = struct{}{}
	}

	for m := range profileMonths {
		merged[m] = struct{}{}
	}

	out := make([]CalendarMonth, 0, len(merged))

	for m := range merged {
		out = append(out, m)
	}

	slices.SortFunc(out, func(a, b CalendarMonth) int {
		if c := cmp.Compare(a.Year, b.Year); c != 0 {
			return c
		}

		return cmp.Compare(a.Month, b.Month)
	})

	return out, "dirty"
}

func selectDirtyMembers(
	allMembers []*domain.Member,
	batch *prerenderDirtySet,
	adjacent []CalendarMonth,
) ([]*domain.Member, map[CalendarMonth]struct{}, bool) {
	hasProfileDirty := batch.hasProfileDirty()
	profileMonths := make(map[CalendarMonth]struct{})
	matchedProfileMembers := make(map[int]struct{}, len(batch.profileMembers))
	matchedProfileChans := make(map[string]struct{}, len(batch.profileChans))

	var targetMembers []*domain.Member

	for _, member := range allMembers {
		if member == nil {
			continue
		}

		profileHit := hasProfileDirty && recordProfileMatch(member, batch, matchedProfileMembers, matchedProfileChans)
		if profileHit {
			addMemberCelebrationMonths(profileMonths, member, adjacent)
		}

		if shouldPrerenderMemberSchedule(member, batch, profileHit) {
			targetMembers = append(targetMembers, member)
		}
	}

	fallbackFullCalendar := hasProfileDirty &&
		(len(matchedProfileMembers) < len(batch.profileMembers) || len(matchedProfileChans) < len(batch.profileChans))

	return targetMembers, profileMonths, fallbackFullCalendar
}

func recordProfileMatch(
	member *domain.Member,
	batch *prerenderDirtySet,
	matchedMembers map[int]struct{},
	matchedChans map[string]struct{},
) bool {
	hit := false

	if matchedMembers != nil && hasIntKey(batch.profileMembers, member.ID) {
		matchedMembers[member.ID] = struct{}{}
		hit = true
	}

	if matchedChans != nil && hasStringKey(batch.profileChans, member.ChannelID) {
		matchedChans[member.ChannelID] = struct{}{}
		hit = true
	}

	return hit
}

func shouldPrerenderMemberSchedule(member *domain.Member, batch *prerenderDirtySet, profileHit bool) bool {
	if member.IsGraduated {
		return false
	}

	return batch.fullSchedule || profileHit ||
		hasIntKey(batch.scheduleMembers, member.ID) ||
		hasStringKey(batch.scheduleChans, member.ChannelID)
}

func addMemberCelebrationMonths(dst map[CalendarMonth]struct{}, member *domain.Member, adjacent []CalendarMonth) {
	if dst == nil || member == nil {
		return
	}

	for _, target := range adjacent {
		if member.Birthday != nil && int(member.Birthday.Month()) == target.Month {
			dst[target] = struct{}{}
		}

		if member.DebutDate != nil && int(member.DebutDate.Month()) == target.Month {
			dst[target] = struct{}{}
		}
	}
}

func hasIntKey(set map[int]struct{}, key int) bool {
	_, ok := set[key]

	return ok
}

func hasStringKey(set map[string]struct{}, key string) bool {
	_, ok := set[key]

	return ok
}
