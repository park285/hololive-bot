package api

import (
	"context"
	"net/http"
	"net/url"
	"time"

	"github.com/gin-gonic/gin"

	"github.com/kapu/hololive-api/internal/service/scheduleposter"
	"github.com/kapu/hololive-shared/pkg/server/ginjson"
	sharedserver "github.com/kapu/hololive-shared/pkg/server/httpserver"
)

func (h *SchedulePosterHandler) GetSchedulePosters(c *gin.Context) {
	if !h.ready(c) {
		return
	}

	query, err := url.ParseQuery(c.Request.URL.RawQuery)
	status := scheduleposter.ReviewStatus(query.Get("status"))

	if err != nil || len(query["status"]) != 1 || !status.Valid() {
		sharedserver.RespondError(c, http.StatusBadRequest, "status must be one review status", nil)

		return
	}

	weekStart, byWeek, ok := schedulePosterListWeek(query, status)
	if !ok {
		sharedserver.RespondError(c, http.StatusBadRequest, "weekStart must be one YYYY-MM-DD date with status=confirmed", nil)

		return
	}

	ctx, cancel := context.WithTimeout(c.Request.Context(), schedulePosterTimeout)
	defer cancel()

	var posters []scheduleposter.Poster

	if byWeek {
		posters, err = h.store.ListWeek(ctx, weekStart, schedulePosterWeekMax)
	} else {
		posters, err = h.store.List(ctx, status, schedulePosterListMax)
	}

	if err != nil {
		h.respondStoreError(c, "list schedule posters", err)

		return
	}

	items := make([]schedulePosterResponse, 0, len(posters))
	for i := range posters {
		items = append(items, newSchedulePosterResponse(&posters[i]))
	}

	ginjson.Respond(c, http.StatusOK, gin.H{"posters": items})
}

func schedulePosterListWeek(query url.Values, status scheduleposter.ReviewStatus) (weekStart time.Time, byWeek, ok bool) {
	values, present := query["weekStart"]

	switch {
	case !present:
		return time.Time{}, false, len(query) == 1
	case len(query) != 2 || len(values) != 1 || status != scheduleposter.ReviewConfirmed || !schedulePosterDatePattern.MatchString(values[0]):
		return time.Time{}, false, false
	}

	weekStart, err := time.Parse(time.DateOnly, values[0])

	return weekStart, true, err == nil
}
