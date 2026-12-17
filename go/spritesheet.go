//go:build spritesheet

package main

import (
	"encoding/json"
	"fmt"
	"image"
	"image/png"
	"os"
	"path/filepath"
)

// The sprites live in package main, so no separate command can import them.
// This file is built only with the spritesheet tag and exits from init,
// before main opens a window: go run -tags spritesheet .
func init() {
	if err := writeSpriteSheet("docs/img"); err != nil {
		fmt.Fprintln(os.Stderr, "spritesheet:", err)
		os.Exit(1)
	}
	os.Exit(0)
}

type sheetSprite struct {
	Name   string `json:"name"`
	Row    int    `json:"row"`
	Frames int    `json:"frames"`
	Still  int    `json:"still"`
}

type sheetIndex struct {
	CellW   int               `json:"cellW"`
	CellH   int               `json:"cellH"`
	FrameMs int               `json:"frameMs"`
	Palette map[string]string `json:"palette"`
	Sprites []sheetSprite     `json:"sprites"`
}

func writeSpriteSheet(dir string) error {
	set := Settings{Theme: "Graphite"}
	_, cols := spritePalette(set)
	most := 0
	for _, sp := range sprites {
		most = max(most, sp.frames)
	}
	img := image.NewNRGBA(image.Rect(0, 0, most*spriteW, len(sprites)*spriteH))
	idx := sheetIndex{CellW: spriteW, CellH: spriteH, FrameMs: int(busyFrame.Milliseconds()), Palette: map[string]string{}}
	for ch, tok := range spriteInk {
		c := cols[ch]
		idx.Palette[tok] = fmt.Sprintf("#%02x%02x%02x", c.R, c.G, c.B)
	}
	for row, sp := range sprites {
		for i := range sp.frames {
			var c canvas
			sp.paint(&c, i)
			for y := range spriteH {
				for x := range spriteW {
					if c[y][x] != 0 {
						img.SetNRGBA(i*spriteW+x, row*spriteH+y, cols[c[y][x]])
					}
				}
			}
		}
		idx.Sprites = append(idx.Sprites, sheetSprite{sp.name, row, sp.frames, sp.still})
	}
	f, err := os.Create(filepath.Join(dir, "sprites.png"))
	if err != nil {
		return err
	}
	if err := png.Encode(f, img); err != nil {
		f.Close()
		return err
	}
	if err := f.Close(); err != nil {
		return err
	}
	js, err := json.MarshalIndent(idx, "", "  ")
	if err != nil {
		return err
	}
	out := append([]byte("window.SPRITES = "), js...)
	return os.WriteFile(filepath.Join(dir, "sprites.js"), append(out, ";\n"...), 0o644)
}
