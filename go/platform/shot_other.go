//go:build !darwin

package platform

import "errors"

const HasWindowShot = false

func WindowShot() ([]byte, error) { return nil, errors.New("no window capture on this system") }

func CopyImage([]byte) error { return errors.New("no image clipboard on this system") }
