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

    func room(in state: ClientState) -> ChatRoom? {
        switch self {
        case .channel(let id):
            guard let channel = state.channels.first(where: { $0.id == id }) else { return nil }
            return ChatRoom(id: id, name: channel.name, topic: channel.topic, memberIds: nil)
        case .peer(let peer):
            guard state.supportsDirects, peer != state.me.id,
                let member = state.members.first(where: { $0.id == peer })
            else { return nil }
            let pair = state.directs.first { $0.kind == .direct && $0.memberIds.contains(peer) }
            let blocked = state.blockedUserIds.contains(peer)
            return ChatRoom(
                id: pair?.id, name: member.name, topic: blocked ? "Blocked" : member.status.label,
                memberIds: [state.me.id, peer])
        case .group(let id):
            guard let group = state.directs.first(where: { $0.id == id && $0.kind == .groupDirect })
            else { return nil }
            return ChatRoom(
                id: id, name: group.title(in: state), topic: "\(group.memberIds.count) members",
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

extension DirectSummary {
    func others(in state: ClientState) -> [Member] {
        memberIds.filter { $0 != state.me.id }.compactMap { id in
            state.members.first { $0.id == id }
        }
    }

    func title(in state: ClientState) -> String {
        if kind == .groupDirect, let name { return name }
        let names = others(in: state).map(\.name)
        return names.isEmpty ? "Only you" : names.joined(separator: ", ")
    }
}
