#if DEBUG
    import XCTest

    final class ComponentLibraryTests: RipcordUITestCase {
        @MainActor
        func testLocalExamplesInBothPalettes() throws {
            try launchFresh(environment: ["RIPCORD_TEST_PALETTE": "1"])
            signIn(try fixture("RIPCORD_OWNER_IDENTITY"), password: try fixture("RIPCORD_OWNER_PASSWORD"))
            openLibrary()
            capture("component-library-test-palette")

            let fire = app.buttons["reaction-🔥"]
            XCTAssertFalse(fire.isSelected)
            fire.tap()
            XCTAssertTrue(fire.isSelected)
            XCTAssertEqual(fire.label, "🔥, 2")

            let reply = "Just in time, @Maya!"
            send("**Just in time**, <@1>!")
            XCTAssertTrue(message(containing: reply).waitForExistence(timeout: 5))
            let mic = app.buttons["toggleMicrophone"]
            mic.tap()
            XCTAssertEqual(mic.value as? String, "Unmuted")
            let messages = app.scrollViews.buttons["tabMessages"]
            messages.tap()
            XCTAssertTrue(messages.isSelected)
            XCTAssertTrue(app.scrollViews.buttons["newMessage"].exists)
            capture("component-library-interactions")
            app.buttons["leaveVoice"].tap()
            XCTAssertFalse(mic.exists)
            capture("component-library-tabs")
            app.buttons["Reset examples"].tap()
            XCTAssertFalse(message(containing: reply).exists)
            XCTAssertEqual(mic.value as? String, "Muted")
            XCTAssertFalse(fire.isSelected)
            XCTAssertEqual(fire.label, "🔥, 1")
            closeLibrary()

            app.terminate()
            app.launchEnvironment["RIPCORD_RESET_SESSION"] = nil
            app.launchEnvironment["RIPCORD_TEST_PALETTE"] = nil
            app.launch()
            openLibrary()
            app.swipeUp()
            capture("component-library-quiet")
            app.buttons["Connecting screen"].tap()
            XCTAssertTrue(app.staticTexts["Connecting…"].waitForExistence(timeout: 5))
            app.navigationBars.buttons.firstMatch.tap()
            closeLibrary()
        }

        @MainActor
        private func openLibrary() {
            let you = app.buttons["tabYou"]
            XCTAssertTrue(you.waitForExistence(timeout: 20))
            you.tap()
            app.swipeUp()
            app.buttons["Component library"].tap()
            XCTAssertTrue(message(containing: "@River").waitForExistence(timeout: 5))
            XCTAssertTrue(composer.exists)
            XCTAssertFalse(app.buttons["attachPhoto"].exists)
        }

        @MainActor
        private func closeLibrary() {
            app.buttons["Done"].tap()
            XCTAssertTrue(composer.waitForNonExistence(timeout: 5))
            XCTAssertTrue(app.buttons["tabYou"].waitForExistence(timeout: 5))
        }
    }
#endif
