import Foundation

/// A pair keeps the same navigation and draft key before and after either
/// participant sends first. A group never becomes a pair, even at size two.
enum ChatDestination: Hashable {
    case channel(Int64)
    case peer(Int64)
    case group(Int64)

    var isDirect: Bool {
        if case .channel = self { return false }
        return true
    }

    var isGroup: Bool {
        if case .group = self { return true }
        return false
    }

    /// Explain a refusal from the core using only facts visible to this account.
    func sendRestriction(in state: ClientState, directory: MemberDirectory) -> (reason: String, unblock: Member?) {
        switch self {
        case .channel:
            return ("You don't have permission to send messages in this channel.", nil)
        case .group(let id):
            if state.directs.first(where: { $0.id == id })?.memberIds.count == 1 {
                return ("Everyone else has left this group.", nil)
            }
        case .peer(let id):
            guard let peer = directory.byId[id] else {
                return ("This conversation is unavailable.", nil)
            }
            if state.blockedUserIds.contains(id) { return ("You blocked \(peer.name).", peer) }
            if peer.banned { return ("\(peer.name) is banned from this server.", nil) }
        }
        return ("You don’t have permission to send messages on this server.", nil)
    }

    func room(in state: ClientState, directory: MemberDirectory) -> ChatRoom? {
        switch self {
        case .channel(let id):
            guard let channel = state.channels.first(where: { $0.id == id }) else { return nil }
            return ChatRoom(id: id, name: channel.name, topic: channel.topic, memberIds: nil)
        case .peer(let peer):
            guard state.supportsDirects, peer != state.me.id, let member = directory.byId[peer]
            else { return nil }
            let pair = state.directs.first { $0.kind == .direct && $0.memberIds.contains(peer) }
            return ChatRoom(
                id: pair?.id, name: member.name, topic: member.directStatus(in: state),
                memberIds: [state.me.id, peer])
        case .group(let id):
            guard let group = state.directs.first(where: { $0.id == id && $0.kind == .groupDirect })
            else { return nil }
            return ChatRoom(
                id: id, name: group.title(excluding: state.me.id, directory: directory), topic: group.memberCount,
                memberIds: group.memberIds)
        }
    }
}

/// Only an unsent pair has no channel id. Only server channels have no
/// participant filter.
struct ChatRoom {
    let id: Int64?
    let name: String
    let topic: String?
    let memberIds: [Int64]?

    var title: String { memberIds == nil ? "#\(name)" : name }
}

extension ClientState {
    /// The protocol reserves negative channel ids for direct conversations.
    var directUnread: [Int64: Int64] {
        readStates.reduce(into: [:]) { counts, read in
            if read.channelId < 0 && read.unreadCount > 0 { counts[read.channelId] = read.unreadCount }
        }
    }
}

extension Member {
    func directStatus(in state: ClientState) -> String {
        if state.blockedUserIds.contains(id) { return "Blocked" }
        if banned { return "Banned" }
        return status.label.capitalized
    }
}

extension DirectSummary {
    var memberCount: String { memberIds.count == 1 ? "1 member" : "\(memberIds.count) members" }

    var lastActivity: Date {
        Date(timeIntervalSince1970: Double(lastMessageAt ?? createdAt) / 1000)
    }

    func title(excluding me: Int64, directory: MemberDirectory) -> String {
        if kind == .groupDirect, let name { return name }
        let names = memberIds.filter { $0 != me }.compactMap { directory.byId[$0]?.name }
        return names.isEmpty ? "Only you" : names.joined(separator: ", ")
    }
}
