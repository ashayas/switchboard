//go:build !darwin && !windows

package platform

import "errors"

func OpenFile(path string) error {
	return errors.New("opening files is not supported on this platform")
}
