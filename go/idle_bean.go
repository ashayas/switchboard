package main

import "time"

func beanTop(sway bool) []string {
	tail := []string{"W         nnnn ", "N         nnkn ", " N        nnnnn"}
	if sway {
		tail = []string{" W        nnnn ", " N        nnkn ", " N        nnnnn"}
	}
	return append([]string{"               ", "          n  n "}, append(tail,
		"  NnNnNnnnnnnn ",
		"  nnnnnnnnnnn  ",
		"   nnnnnnnnn   ",
	)...)
}

func beanStand(sway bool, legs ...string) []string { return stack(beanTop(sway), legs...) }

func beanSit(eye string, tail ...string) []string {
	return append([]string{
		"               ",
		"       n  n    ",
		"       nnnn    ",
		"       nn" + eye + "n    ",
		"       nnnnn   ",
		"      nnnn     ",
		"     nNnNn     ",
	}, tail...)
}

var beanSitTail = []string{"     nnnnn     ", " W  nnnnnn     ", " NNnnnn nn     "}

func beanCurl(breath bool) []string {
	if breath {
		return []string{
			"      ....     ",
			"        .      ",
			"       .       ",
			"      ....     ",
			"    nnnnn  n  n",
			"  nnnnnnnn nnnn",
			" nnnNnNnnnnnnnn",
			" nnnnnnnnnnnkkn",
			" nnnnnnnnnnnnnn",
			"  NNNNNNNNNNNWW",
		}
	}
	return []string{
		"               ",
		"               ",
		"               ",
		"               ",
		"           n  n",
		"    nnnnn  nnnn",
		"  nnNnNnnnnnnnn",
		" nnnnnnnnnnnkkn",
		" nnnnnnnnnnnnnn",
		"  NNNNNNNNNNNWW",
	}
}

var beanSides = map[string][]string{
	"stand":  beanStand(false, "   n n   n n   ", "   n n   n n   "),
	"walk0":  beanStand(false, "   n n   nn    ", "  n   n  nn    "),
	"walk1":  beanStand(false, "   n n   n n   ", "   n n   n n   "),
	"walk2":  beanStand(true, "   nn    n n   ", "   nn   n   n  "),
	"walk3":  beanStand(true, "   n n   n n   ", "   n n   n n   "),
	"crouch": append(append([]string{"", ""}, beanTop(false)[1:]...), "   nn    nn    "),
	"launch": {
		"           n  n",
		"           nnnn",
		"           nnkn",
		"          nnnnn",
		"        Nnnnn  ",
		"      nNnNn n  ",
		"W   nnnnnn   n ",
		" N nnnnnn      ",
		"  Nnnnn        ",
		"   nn nn       ",
	},
	"rise": {
		"           n  n",
		"           nnnn",
		"         nnnnkn",
		"       nnnnnnnn",
		"      NnNnnn nn",
		"     nnnnn     ",
		"WNNnnnnn       ",
		"   n n         ",
		"  n n          ",
		"               ",
	},
	"level": {
		"               ",
		"               ",
		"          n  n ",
		"W         nnnn ",
		" N        nnkn ",
		"  NnNnNnnnnnnnn",
		"  nnnnnnnnnnn n",
		"n n nnnnnnnn   ",
		"               ",
		"               ",
	},
	"fall": {
		"  n n          ",
		"   nNn         ",
		"WNNnnnnn       ",
		"     nnnnn     ",
		"      nnnnnn  n",
		"       nnnnnnnn",
		"         nnnnkn",
		"          nnnnn",
		"          n  n ",
		"               ",
	},
	"lean": {
		"               ",
		"               ",
		"W              ",
		" N             ",
		"  NnNnn   n  n ",
		"  nnnnnnnnnnn  ",
		"   nnnnnnnnnkn ",
		"   n n  nnnnnnn",
		"   n n   n  n  ",
		"   n n   n  n  ",
	},
	"sitHalf": {
		"               ",
		"        n  n   ",
		"        nnnn   ",
		"        nnkn   ",
		"        nnnnn  ",
		"W     nNnnnn   ",
		" N  nnnnnnn    ",
		"  Nnnnnnnnn    ",
		"    nn   n n   ",
		"    nn   n n   ",
	},
	"sit":      beanSit("k", beanSitTail...),
	"sitBlink": beanSit("N", beanSitTail...),
	"sitFlick": beanSit("k", "W    nnnnn     ", " N  nnnnnn     ", beanSitTail[2]),
	"settle": {
		"               ",
		"               ",
		"               ",
		"               ",
		"               ",
		"          n  n ",
		"W         nnnn ",
		" N        nnkn ",
		"  NnNnNnnnnnnn ",
		"  nnnnnnnnnnnn ",
	},
	"curl0": beanCurl(false),
	"curl1": beanCurl(true),
}

var beanFronts = map[string][]string{
	"front": {
		"               ",
		"     n   n     ",
		"     nnnnn     ",
		"     nkNkn     ",
		"     nnnnn   W ",
		"    nnnnnnn  N ",
		"    nnnnnnn N  ",
		"    nnnnnnnN   ",
		"     n   n     ",
		"     n   n     ",
	},
	"rear": {
		"               ",
		"     n   n     ",
		"     nnnnn     ",
		"     nnnnn     ",
		" W   nNnNn     ",
		" N  nNnNnNn    ",
		"  N nnnnnnn    ",
		"   Nnnnnnnn    ",
		"     n   n     ",
		"     n   n     ",
	},
}

func beanSitAct(face, back string) []walkPose {
	return []walkPose{
		{"stand" + face, 2}, {"sitHalf" + face, 3},
		{"sit" + face, 14}, {"sitFlick" + face, 4}, {"sit" + face, 10}, {"sitFlick" + face, 4},
		{"sit" + face, 12}, {"sitBlink" + face, 2}, {"sit" + face, 10}, {"sit" + back, 18}, {"sit" + face, 10},
		{"sitHalf" + face, 3}, {"stand" + face, 3},
	}
}

func beanNapAct(face, back string) []walkPose {
	spin := []walkPose{{"stand" + face, 3}, {"front", 3}, {"stand" + back, 3}, {"rear", 3}}
	ps := append(spin, walkPose{"stand" + face, 3}, walkPose{"settle" + face, 8})
	for range 5 {
		ps = append(ps, walkPose{"curl0" + face, 14}, walkPose{"curl1" + face, 14})
	}
	return append(ps, walkPose{"settle" + face, 8}, walkPose{"stand" + face, 4})
}

var bean = &creature{
	name:    "bean",
	cols:    15,
	rows:    10,
	pace:    2,
	tick:    80 * time.Millisecond,
	walk:    []string{"walk0", "walk1", "walk2", "walk3"},
	air:     []string{"rise", "level", "fall"},
	hopUp:   []walkPose{{"crouch", 4}, {"launch", 2}},
	hopDown: []walkPose{{"crouch", 1}, {"lean", 2}},
	land:    []walkPose{{"crouch", 3}, {"stand", 1}},
	side:    beanSides,
	front:   beanFronts,
	acts: func(face, back string) [][]walkPose {
		return [][]walkPose{beanSitAct(face, back), beanNapAct(face, back)}
	},
}
