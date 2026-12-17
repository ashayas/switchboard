//go:build !darwin && !windows && !linux

package platform

func ListenForURLs(scheme string) error { return nil }
