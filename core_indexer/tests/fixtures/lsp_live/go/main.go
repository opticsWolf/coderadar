package main

import "example.com/coderadarfixture/math"

func main() {
	_ = math.Add(1, 2)
	var adder math.Adder = math.IntAdder{}
	_ = adder.Add(3, 4)
}
