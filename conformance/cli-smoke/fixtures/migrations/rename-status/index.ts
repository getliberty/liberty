import {at, defineMigration, set} from 'sanity/migrate'

export default defineMigration({
  title: 'Publish pending articles',
  documentTypes: ['article'],
  migrate: {
    document(doc) {
      if (doc.status === 'pending') {
        return at('status', set('published'))
      }
      return undefined
    },
  },
})
