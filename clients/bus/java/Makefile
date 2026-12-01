JAVAC ?= javac
JAVA ?= java
OUT := out

SOURCES := $(wildcard src/tentabus/*.java)
EXAMPLE := $(wildcard src/example/*.java)
TESTS := $(wildcard test/tentabus/*.java)

all: $(OUT)/classes/.built

$(OUT)/classes/.built: $(SOURCES) $(EXAMPLE)
	mkdir -p $(OUT)/classes
	$(JAVAC) --release 17 -encoding UTF-8 -Xlint:all -d $(OUT)/classes $(SOURCES) $(EXAMPLE)
	touch $@

test: all
	mkdir -p $(OUT)/test-classes
	$(JAVAC) --release 17 -encoding UTF-8 -cp $(OUT)/classes -d $(OUT)/test-classes $(TESTS)
	$(JAVA) -cp $(OUT)/classes:$(OUT)/test-classes tentabus.ClientTests

clean:
	rm -rf $(OUT)

.PHONY: all test clean
