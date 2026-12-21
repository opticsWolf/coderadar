package math

type Adder interface {
	Add(a, b int) int
}

type IntAdder struct{}

func (IntAdder) Add(a, b int) int {
	return a + b
}

func Add(a, b int) int {
	return a + b
}
