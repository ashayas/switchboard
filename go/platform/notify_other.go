//go:build !darwin

package platform

const HasNotifications = false

func Notify(string, string) {}
