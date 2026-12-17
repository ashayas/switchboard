package main

import (
	"sync"

	"github.com/nullentropy/caution/terminal/gfx"
	"github.com/nullentropy/caution/terminal/text"
)

var (
	shaperMu sync.Mutex
	shaper   = sync.OnceValue(func() *text.Shaper {
		reg := text.NewRegistry()
		for family, b := range map[string][]byte{"Inter": interFont, "JetBrains Mono": monoFont, "Lucide": iconFont} {
			if ff, err := text.ParseFont(b); err == nil {
				reg.Add(family, ff)
			}
		}
		reg.SetDefaults("Inter", "JetBrains Mono", nil)
		return text.NewShaper(reg)
	})
)

func drawnW(s string, size float64, opts gfx.FontOpts) float64 {
	sh := shaper()
	shaperMu.Lock()
	defer shaperMu.Unlock()
	return float64(sh.Shape(gfx.NewFont(float32(size), opts), 2, s).Width)
}

func iconW(glyph string, size float64) float64 {
	return drawnW(glyph, size, gfx.FontOpts{Family: "Lucide"})
}
