package apiclient

import (
	"net/http"
	"testing"

	"github.com/kapu/hololive-shared/pkg/constants"
)

func TestNewRequestSendsKakaoTalkUserAgent(t *testing.T) {
	client := &APIClient{}

	req, err := client.newRequest(t.Context(), http.MethodGet, "https://holodex.example/api/v2/live", "test-key")
	if err != nil {
		t.Fatalf("newRequest() error = %v", err)
	}

	if got := req.Header.Get("User-Agent"); got != constants.KakaoTalkAndroidUserAgent {
		t.Fatalf("User-Agent = %q, want %q", got, constants.KakaoTalkAndroidUserAgent)
	}
}
