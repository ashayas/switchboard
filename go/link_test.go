package main

import (
	"testing"
	"time"
)

func TestInstallLinksNameOneThemeOrOneAnimation(t *testing.T) {
	good := map[string]installLink{
		"switchboard://install?theme=solarized-dark": {"theme", "solarized-dark"},
		"switchboard://install?animation=cat_2":      {"animation", "cat_2"},
		"switchboard://install/?theme=a.b":           {"theme", "a.b"},
	}
	for raw, want := range good {
		if got, err := parseInstallLink(raw); err != nil || got != want {
			t.Errorf("%s: %+v %v", raw, got, err)
		}
	}
	for _, raw := range []string{
		"https://install?theme=x",
		"switchboard://remove?theme=x",
		"switchboard://install",
		"switchboard://install?theme=a&animation=b",
		"switchboard://install?theme=a&theme=b",
		"switchboard://install?theme=../../etc",
		"switchboard://install?theme=",
		"switchboard://install/extra?theme=x",
	} {
		if l, err := parseInstallLink(raw); err == nil {
			t.Errorf("%s parsed as %+v", raw, l)
		}
	}
}

func TestTheGalleryDownloadsAgainOnlyWhenTheLastGoodOneIsOverFiveMinutesOld(t *testing.T) {
	now := time.Date(2026, 12, 5, 12, 0, 0, 0, time.UTC)
	for at, want := range map[time.Time]bool{
		{}:                          true,
		now.Add(-time.Minute):       false,
		now.Add(-5 * time.Minute):   false,
		now.Add(-5*time.Minute - 1): true,
	} {
		if got := galleryStale(at, now); got != want {
			t.Errorf("last download %v ago: stale = %v, want %v", now.Sub(at), got, want)
		}
	}
}
