//go:build !darwin && !linux

package platform

func ServersIn(dir string) ([]Server, error) { return nil, nil }
