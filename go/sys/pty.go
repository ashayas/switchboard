package sys

import "errors"

var ErrNoTerminal = errors.New("this system has no pseudo-terminal Switchboard can use")

const termCols, termRows = 250, 50
