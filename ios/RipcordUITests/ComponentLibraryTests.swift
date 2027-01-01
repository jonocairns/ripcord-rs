#if DEBUG
    import XCTest

    final class ComponentLibraryTests: RipcordUITestCase {
        @MainActor
        private func captureSignedInExamples() throws {
            try launchFresh(environment: ["RIPCORD_TEST_PALETTE": "1"])
            signIn(try fixture("RIPCORD_OWNER_IDENTITY"), password: try fixture("RIPCORD_OWNER_PASSWORD"))
            openLibrary()
            capture("component-library-test-palette")

            let fire = app.buttons["reaction-🔥"]
            XCTAssertFalse(fire.isSelected)
            fire.tap()
            XCTAssertTrue(fire.isSelected)
            XCTAssertEqual(fire.label, "🔥, 2")
            XCTAssertTrue(app.buttons["Neither"].exists)

            let reply = "Just in time, @Maya!"
            send("**Just in time**, <@1>!")
            XCTAssertTrue(message(containing: reply).waitForExistence(timeout: 5))
            app.buttons["benchNavigation"].tap()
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
            XCTAssertFalse(fire.isSelected)
            XCTAssertEqual(fire.label, "🔥, 1")
            app.buttons["benchNavigation"].tap()
            XCTAssertEqual(mic.value as? String, "Muted")
            closeLibrary()

            app.terminate()
            app.launchEnvironment["RIPCORD_RESET_SESSION"] = nil
            app.launchEnvironment["RIPCORD_TEST_PALETTE"] = nil
            app.launch()
            openLibrary()
            capture("component-library-quiet")
            app.buttons["benchNavigation"].tap()
            capture("bench-navigation")
            app.buttons["Connecting screen"].tap()
            XCTAssertTrue(app.staticTexts["Connecting…"].waitForExistence(timeout: 5))
            app.navigationBars.buttons.firstMatch.tap()
            app.buttons["benchAbout"].tap()
            XCTAssertTrue(app.navigationBars["About"].waitForExistence(timeout: 5))
            app.navigationBars.buttons.firstMatch.tap()
            closeLibrary()
        }

        @MainActor
        func testComposerIsReachableWithLargerTextAndKeyboard() async throws {
            try launchFresh()
            app.buttons["Developer"].tap()
            app.buttons["Component library"].tap()
            XCTAssertTrue(composer.waitForExistence(timeout: 5))
            for button in ["Sending", "Light", "Dark"] {
                let frame = app.buttons[button].frame
                XCTAssertGreaterThanOrEqual(min(frame.width, frame.height), 44, button)
            }
            capture("bench-messages")
            app.buttons["Sending"].tap()
            let send = app.buttons["sendMessage"]
            XCTAssertFalse(send.isEnabled)
            app.buttons["Editing"].tap()
            XCTAssertEqual(send.label, "Save edit")
            let size = app.sliders["Text size"]
            let originalSize = size.value as? String
            size.adjust(toNormalizedSliderPosition: 0.55)
            XCTAssertNotEqual(size.value as? String, originalSize)
            app.buttons["Retry"].tap()
            XCTAssertEqual(send.label, "Retry")
            capture("bench-browse")
            composer.tap()
            XCTAssertTrue(app.keyboards.firstMatch.waitForExistence(timeout: 5))
            XCTAssertFalse(app.buttons["benchExample"].exists)
            XCTAssertTrue(send.isHittable)
            capture("bench-keyboard")
            send.tap()
            XCTAssertTrue(message(containing: "See you at 8!").waitForExistence(timeout: 5))

            // The rest only exercises local examples for the screenshot catalogue.
            guard ProcessInfo.processInfo.environment["RIPCORD_SCREENSHOT_DIR"]?.isEmpty == false else {
                app.buttons["Done"].tap()
                XCTAssertTrue(app.textFields["identity"].waitForExistence(timeout: 5))
                return
            }
            app.buttons["Reset examples"].tap()
            XCTAssertEqual(size.value as? String, originalSize)
            app.buttons["benchVoice"].tap()
            capture("bench-voice")
            app.buttons["Listen only"].tap()
            let local = app.descendants(matching: .any)["voiceMember-River"]
            XCTAssertTrue(local.label.contains("Listen only"))
            XCTAssertFalse(app.buttons["toggleMicrophone"].exists)
            capture("bench-pair")
            app.buttons["toggleDeafen"].tap()
            XCTAssertTrue(local.label.contains("Deafened"))
            app.buttons["leaveVoice"].tap()
            XCTAssertTrue(app.buttons["Left"].isSelected)
            XCTAssertFalse(local.exists)
            capture("bench-left")
            app.buttons["benchExample"].tap()
            let barOption = app.collectionViews.buttons["Voice bar"]
            XCTAssertTrue(barOption.waitForExistence(timeout: 5))
            XCTAssertFalse(app.buttons["Faces"].exists)
            barOption.tap()
            app.buttons["Rejoin example"].tap()
            XCTAssertTrue(local.exists)
            app.buttons["benchControls"].tap()
            app.buttons["Light"].tap()
            XCTAssertTrue(app.buttons["Light"].isSelected)
            capture("bench-controls")
            app.buttons["Saving"].tap()
            XCTAssertFalse(app.buttons["Saving…"].isEnabled)
            app.buttons["Ready"].tap()
            app.buttons["Discard name changes"].tap()
            app.buttons["Discard changes"].tap()
            await waitUntil(app.textFields["Display name"], NSPredicate(format: "value == 'Maya'"), timeout: 5)
            await waitUntil(app.buttons["Save name"], NSPredicate(format: "exists == true AND isEnabled == false"), timeout: 5)
            app.buttons["benchExample"].tap()
            app.buttons["Empty state"].tap()
            app.buttons["No results"].tap()
            XCTAssertTrue(app.staticTexts["No results for “Maya”"].exists)
            app.buttons["Done"].tap()
            XCTAssertTrue(app.textFields["identity"].waitForExistence(timeout: 5))
            app.terminate()
            try captureSignedInExamples()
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
