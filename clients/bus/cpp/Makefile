CC ?= cc
CXX ?= c++
CFLAGS ?= -std=c11 -O2 -Wall -Wextra -Wno-unused-function
CXXFLAGS ?= -std=c++17 -O2 -Wall -Wextra
CURL_CFLAGS := $(shell curl-config --cflags)
CURL_LIBS := $(shell curl-config --libs)
BUILD := build

all: $(BUILD)/example $(BUILD)/test_tentabus

$(BUILD)/tentabus_c.o: ../c/tentabus.c ../c/tentabus.h | $(BUILD)
	$(CC) $(CFLAGS) $(CURL_CFLAGS) -c ../c/tentabus.c -o $@

$(BUILD)/example: example.cpp tentabus.hpp $(BUILD)/tentabus_c.o
	$(CXX) $(CXXFLAGS) example.cpp $(BUILD)/tentabus_c.o $(CURL_LIBS) -o $@

$(BUILD)/test_tentabus: test_tentabus.cpp tentabus.hpp $(BUILD)/tentabus_c.o
	$(CXX) $(CXXFLAGS) test_tentabus.cpp $(BUILD)/tentabus_c.o $(CURL_LIBS) -o $@

test: $(BUILD)/example $(BUILD)/test_tentabus
	./$(BUILD)/test_tentabus

$(BUILD):
	mkdir -p $(BUILD)

clean:
	rm -rf $(BUILD)

.PHONY: all test clean
