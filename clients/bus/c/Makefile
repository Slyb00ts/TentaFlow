CC ?= cc
CFLAGS ?= -std=c11 -O2 -Wall -Wextra -Wno-unused-function
CURL_CFLAGS := $(shell curl-config --cflags)
CURL_LIBS := $(shell curl-config --libs)
BUILD := build

all: $(BUILD)/example $(BUILD)/test_tentabus

$(BUILD)/libtentabus.o: tentabus.c tentabus.h | $(BUILD)
	$(CC) $(CFLAGS) $(CURL_CFLAGS) -c tentabus.c -o $@

$(BUILD)/example: example.c $(BUILD)/libtentabus.o
	$(CC) $(CFLAGS) $(CURL_CFLAGS) example.c $(BUILD)/libtentabus.o $(CURL_LIBS) -o $@

$(BUILD)/test_tentabus: test_tentabus.c $(BUILD)/libtentabus.o
	$(CC) $(CFLAGS) $(CURL_CFLAGS) test_tentabus.c $(BUILD)/libtentabus.o $(CURL_LIBS) -o $@

test: $(BUILD)/example $(BUILD)/test_tentabus
	./$(BUILD)/test_tentabus

$(BUILD):
	mkdir -p $(BUILD)

clean:
	rm -rf $(BUILD)

.PHONY: all test clean
