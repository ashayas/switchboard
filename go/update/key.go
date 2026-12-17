package update

import (
	"crypto/ed25519"
	"encoding/base64"
)

const releaseKeyBase64 = "w1mD7mzGke1WGpcjs8mrlzmLtxC/z5j5eryHQhK3XSM="

func releaseKey() ed25519.PublicKey {
	b, err := base64.StdEncoding.DecodeString(releaseKeyBase64)
	if err != nil || len(b) != ed25519.PublicKeySize {
		return nil
	}
	return b
}
