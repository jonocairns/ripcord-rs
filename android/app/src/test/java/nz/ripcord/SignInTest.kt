package nz.ripcord

import java.net.InetAddress
import kotlinx.coroutines.runBlocking
import org.junit.Assert.*
import org.junit.Test
import uniffi.ripcord.Auth
import uniffi.ripcord.ErrorCode
import uniffi.ripcord.LoginMode
import uniffi.ripcord.LoginRequest
import uniffi.ripcord.LoginResponse
import uniffi.ripcord.NoHandle
import uniffi.ripcord.RipcordException
import uniffi.ripcord.ServerInfo
import uniffi.ripcord.Tokens
import uniffi.ripcord.Verify2faRequest

class SignInTest {
    private val server = ServerInfo("1", "Home", null, "1", hasPassword = false, allowNewUsers = true,
        logo = null, separateRegistration = true, registrationName = true)

    @Test fun localPermissionFollowsTheResolvedAddressAndExcludesLoopback() {
        for (ip in listOf("10.0.2.2", "172.31.0.1", "192.168.0.1", "169.254.1.2", "fe80::1", "fc01::1", "fd00::1")) {
            assertTrue(ip, InetAddress.getByName(ip).isLocalServer())
        }
        for (ip in listOf("172.32.0.1", "127.0.0.1", "::1", "2001:db8::1")) {
            assertFalse(ip, InetAddress.getByName(ip).isLocalServer())
        }
    }

    @Test fun registrationFieldsNeverLeakIntoSignInOrLegacyNames() {
        val form = SignInForm("home.example", "  River@example.org  ").apply {
            password = " pass phrase "
            editedName = "River Song"
            invite = "  my-invite "
            joinPassword = "join"
        }
        val signIn = LoginRequest("River@example.org", " pass phrase ", mode = LoginMode.SIGN_IN)
        assertEquals(signIn, form.loginRequest(server))
        form.registering = true
        val register = signIn.copy(mode = LoginMode.REGISTER, invite = "my-invite", displayName = "River Song")
        assertEquals(register, form.loginRequest(server))
        assertEquals(register.copy(displayName = null), form.loginRequest(server.copy(registrationName = false)))
        assertEquals(register.copy(mode = null, displayName = null, serverPassword = "join"),
            form.loginRequest(server.copy(separateRegistration = false, hasPassword = true)))
    }

    @Test fun restrictedServersRequireJoinCredentialsAndRejectOwnerCreation() {
        val form = SignInForm().apply { registering = true; editedName = "River" }
        val restricted = server.copy(allowNewUsers = false, hasPassword = true)
        form.invite = "join-me"
        assertNull(form.loginRequest(restricted))
        form.joinPassword = "join"
        form.invite = " "
        assertNull(form.loginRequest(restricted))
        form.invite = " rc-owner-example"
        assertNull(form.loginRequest(restricted))
        assertTrue(form.error.orEmpty().contains("desktop"))
        form.invite = "join-me"
        assertEquals("join", form.loginRequest(restricted)?.serverPassword)
    }

    @Test fun challengeSupportsRecoveryAndIsBoundToTheServer() = runBlocking {
        val auth = object : Auth(NoHandle) {
            override suspend fun info() = server
            override suspend fun login(request: LoginRequest) = LoginResponse.TwoFactorRequired("challenge")
            override suspend fun verify2fa(request: Verify2faRequest): Tokens {
                if (request != Verify2faRequest("challenge", "one-time", true)) {
                    throw RipcordException.Api(ErrorCode.BAD_REQUEST, "Invalid code", null, null)
                }
                return Tokens("access", "refresh")
            }
        }
        val form = SignInForm("home.example", "River").apply { password = "password" }
        assertNull(form.authenticate(auth))
        assertTrue(form.verifying)
        assertEquals("", form.password)
        form.code = "123456"
        val failure = runCatching { form.authenticate(auth) }.exceptionOrNull()
        assertTrue(failure is RipcordException.Api)
        assertTrue(form.verifying)
        form.code = " one-time "
        form.recovery = true
        assertEquals(Tokens("access", "refresh"), form.authenticate(auth))
        form.joinPassword = "join"
        form.invite = "invite"
        form.changeServer("elsewhere.example")
        assertFalse(form.verifying)
        assertNull(form.server)
        assertFalse(form.recovery)
        assertEquals("", form.code)
        assertEquals("", form.joinPassword)
        assertEquals("", form.invite)
    }

    @Test fun lateDiscoveryCannotOfferRegistrationOnAnotherServer() = runBlocking {
        val form = SignInForm("home.example", "River").apply { password = "password" }
        form.discover(object : Auth(NoHandle) {
            override suspend fun info(): ServerInfo {
                form.changeServer("elsewhere.example")
                return server
            }
        })
        assertNull(form.server)
        assertEquals("", form.password)
        assertFalse(form.canSubmit)
    }

    @Test fun registrationCountsUnicodeScalarsWithoutBlockingOldPasswords() {
        val form = SignInForm("home.example", "River")
        form.password = "123456😀"
        assertTrue(form.canSubmit)
        form.registering = true
        assertFalse(form.canSubmit)
        form.password += "a"
        assertTrue(form.canSubmit)
        assertTrue(validNewPassword("😀".repeat(128)))
        assertFalse(validNewPassword("😀".repeat(129)))
    }

    @Test fun errorsShowUsefulDetailsWithoutExposingDiagnostics() {
        assertEquals("Too many attempts. Try again in 2 s.",
            errorMessage(RipcordException.Api(ErrorCode.RATE_LIMITED, "wait", null, 1001uL)))
        assertEquals("Wrong code", errorMessage(RipcordException.Api(ErrorCode.BAD_REQUEST, "Wrong code", "code", null)))
        assertEquals("Your session expired. Sign in again.", errorMessage(RipcordException.Closed(4003u, "internal")))
        assertFalse(errorMessage(RipcordException.Network("internal")).contains("internal"))
    }
}
